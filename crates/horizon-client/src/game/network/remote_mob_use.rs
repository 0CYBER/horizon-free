//! A server's client right-clicking a mob: vanilla's client runs
//! `Player.interactOn` on its own level (`MultiPlayerGameMode.interact`) to
//! learn whether the click ends on the mob or goes on to the held item
//! (`Minecraft.startUseItem` then sends UseItem). The server does the real
//! interaction; this is what the client's copy of the mob answers.
use super::Game;
use horizon_client::actions::Action;
use horizon_client::{
    first_person::Hand,
    mobs::{
        Mob, Species, armadillo, equine, llama, nautilus, panda,
        sheep_dye::{self, Answer},
        villager,
    },
};

impl Game<'_> {
    /// Whether mob `i` takes a right click with `hand`'s item on this
    /// client (`Mob.interact`'s result consumes the action).
    pub(super) fn remote_mob_takes(&mut self, i: usize, hand: Hand) -> bool {
        self.remote_mob_answers(i, hand, true)
    }

    /// The same answer, changing nothing: an allay's, a dyed sheep's and a wolf's dyed
    /// collar's answer is the interaction itself, and the controller's guide asks every frame.
    pub(super) fn remote_mob_would_take(&mut self, i: usize, hand: Hand) -> bool {
        self.remote_mob_answers(i, hand, false)
    }

    fn remote_mob_answers(&mut self, i: usize, hand: Hand, act: bool) -> bool {
        let Some(m) = self.mobs.get(i).filter(|m| m.alive()) else {
            return false;
        };
        let stack = match hand {
            Hand::Main => self.stack_in(self.selected),
            Hand::Off => self.offhand.as_ref(),
        };
        let item = stack.map_or("", |s| &*s.item);
        let baby = m.is_baby();
        // Mob.checkAndHandleImportantInteractions: a lead, a named name tag,
        // any spawn egg (a client level answers SUCCESS_SERVER before
        // `spawnOffspringFromSpawnEgg` reads the egg's type on the server).
        if item == "minecraft:lead"
            || item == "minecraft:name_tag" && stack.is_some_and(|s| s.custom_name().is_some())
            || stack.is_some_and(|s| {
                horizon_client::block_entity_item::is_spawn_egg(s, world_items!(self).get(&s.item))
            })
        {
            return true;
        }
        // Armadillo.mobInteract: a rolled-up armadillo fails before
        // AgeableMob/Animal.mobInteract, so food and age lock are not taken.
        let brush = m.species() == Species::Armadillo
            && stack.is_some_and(|s| {
                self.stack_can_perform(
                    s,
                    super::item_abilities::ability::BRUSH_BRUSH,
                    &*s.item == "minecraft:brush",
                )
            });
        if m.species() == Species::Armadillo && !brush && armadillo::scared(m) {
            return false;
        }
        // Panda.mobInteract: a scared panda passes and one lying on its back
        // takes any item (it gets up on the server). Its bamboo is taken on a
        // client only by a baby that ages up; an adult's breeding and eating
        // need a ServerLevel, so the click passes to the item.
        if m.species() == Species::Panda {
            if panda::scared(m) {
                return false;
            }
            if panda::is_on_back(m) {
                return true;
            }
            if m.kind.food.iter().any(|f| f.as_str() == item) {
                return baby && !m.extra.age_locked;
            }
        }
        // AgeableMob.mobInteract: a golden dandelion on a baby that can be age
        // locked is SUCCESS on a client too (the server sets the lock).
        if self.age_lock_takes(m, item) {
            return true;
        }
        // Sheep.mobInteract: shears and dye, before Animal.mobInteract. The
        // player hears DYE_USE from this client: the server leaves them out.
        if m.species() == Species::Sheep
            && let Some(stack) = stack
        {
            let answer = sheep_dye::answer(m, self.sheep_held(stack), true);
            if answer != Answer::Passed {
                if act && matches!(answer, Answer::Dyed(_)) {
                    self.play_mob_bound_sound(i, "minecraft:item.dye.use", 7, 1.0, 1.0, false);
                }
                return true;
            }
        }
        // Animal.mobInteract: its food is CONSUME on a client. A nautilus
        // overrides mobInteract, and an untamed one only takes its taming
        // items, so it answers in its own arm below. A tame parrot never eats
        // (`Parrot.isFood` is false), so its seeds reach the sit test.
        if m.kind.flags.animal
            && !matches!(m.species(), Species::Nautilus | Species::ZombieNautilus)
            && !tame_parrot(m)
            && m.kind.food.iter().any(|f| f.as_str() == item)
        {
            return true;
        }
        let sneaking = self.keys.held(Action::Sneak);
        let shears = stack
            .is_some_and(|s| self.stack_shears(s, super::item_abilities::ability::SHEARS_HARVEST));
        match m.species() {
            // Villager.mobInteract: trading, or a baby's head shake. A sleeping
            // villager falls back to super.mobInteract, which passes.
            Species::Villager => item != "minecraft:villager_spawn_egg" && !villager::sleeping(m),
            // WanderingTrader.mobInteract: trading.
            Species::WanderingTrader => item != "minecraft:villager_spawn_egg",
            // AbstractHorse, Camel: ridden (or their inventory opened); a baby only eats.
            s if equine::is_equine(s)
                || llama::is_llama(s)
                || matches!(s, Species::Camel | Species::CamelHusk) =>
            {
                !baby
            }
            // Pig / Strider.mobInteract: a saddled one nobody rides is ridden
            // (`!isVehicle()`). An unsaddled adult takes a saddle even while
            // occupied (`Equippable.equipOnTarget`).
            Species::Pig | Species::Strider => steerable_takes(
                baby,
                m.extra.saddled(),
                self.remote_mob_is_vehicle(m),
                sneaking,
                item,
            ),
            // HappyGhast.mobInteract: a harnessed adult is ridden.
            Species::HappyGhast => !baby && m.extra.body_id().is_some(),
            // Wolf, Cat and Parrot.mobInteract: a tame pet answers its owner
            // only, and a parrot only on the ground.
            Species::Wolf | Species::Cat | Species::Parrot => {
                // The server's tags when it sent them (`Game::items`), as the
                // server's own `mobInteract` reads them.
                let tag = |t: &str| {
                    self.items()
                        .item_tags
                        .get(t)
                        .is_some_and(|t| t.contains(item))
                };
                let tag = match m.species() {
                    Species::Wolf => tag("minecraft:wolf_collar_dyes"),
                    Species::Parrot => tag("minecraft:parrot_poisonous_food"),
                    _ => false,
                };
                // The dye colour is the held stack's effective `minecraft:dye`
                // component, as the server reads it, not the item id's suffix.
                let dye_color = stack.and_then(|s| {
                    sheep_dye::dye_color(
                        s,
                        self.items().get(&s.item).and_then(|i| i.dye.as_deref()),
                    )
                });
                let takes = tamable_takes(m, self.remote_owns(m), tag, dye_color);
                // Wolf.mobInteract dyes the collar on the client too, where the
                // player hears DYE_USE: the server leaves them out. A cat's
                // comes from the server.
                if act
                    && takes
                    && tag
                    && m.species() == Species::Wolf
                    && let Some(color) = dye_color
                {
                    self.play_mob_bound_sound(i, "minecraft:item.dye.use", 7, 1.0, 1.0, false);
                    self.mobs[i].extra.color = color;
                }
                takes
            }
            // Allay.mobInteract: gives an item or takes it back.
            Species::Allay if !act => self.allay_would_take(i, hand, stack.cloned()),
            Species::Allay => self.predict_allay_interaction(i, hand, stack.cloned()),
            Species::Cow | Species::Goat => item == "minecraft:bucket" && !baby,
            Species::Mooshroom => {
                !baby
                    && (matches!(item, "minecraft:bucket" | "minecraft:bowl")
                        || shears
                        || m.extra.variant == 1 && self.res.items().stew_effects(item).is_some())
            }
            // SnowGolem.mobInteract: shears take the pumpkin off.
            Species::SnowGolem => shears && !m.extra.sheared,
            // AbstractNautilus.mobInteract: an untamed adult only answers its
            // taming items, a tame one is fed, mounted or opens its screen.
            Species::Nautilus | Species::ZombieNautilus => {
                let taming: Vec<String> = self
                    .res
                    .items()
                    .item_tags
                    .get("minecraft:nautilus_taming_items")
                    .map(|t| t.iter().cloned().collect())
                    .unwrap_or_default();
                nautilus_takes(nautilus::is_food(m, item, &taming), m.extra.tame, baby)
            }
            // Dolphin.mobInteract: a #minecraft:fishes item is SUCCESS on both
            // sides (the server feeds it), so the client swings and keeps the fish.
            Species::Dolphin => self
                .res
                .items()
                .item_tags
                .get("minecraft:fishes")
                .is_some_and(|t| t.contains(item)),
            // IronGolem.mobInteract.
            Species::IronGolem => iron_golem_takes(item, m.health, m.attrs.max_health),
            // CopperGolem.mobInteract.
            Species::CopperGolem => copper_golem_takes(
                item,
                shears,
                m.extra.main_hand_stack().is_some(),
                self.golem_shearable(i),
            ),
            // Bucketable.bucketMobPickup.
            Species::Cod
            | Species::Salmon
            | Species::TropicalFish
            | Species::Pufferfish
            | Species::Axolotl => item == "minecraft:water_bucket",
            // SulfurCube.mobInteract ends in Bucketable.bucketMobPickup, which
            // also runs on a client: an empty bucket on an unprimed adult
            // (its swallowable items and shears are answered before that).
            Species::SulfurCube => {
                item == "minecraft:bucket"
                    && !baby
                    && !horizon_client::mobs::sulfur_cube::primed(m)
                    && !horizon_client::mobs::sulfur_cube::swallowable(m, item)
            }
            // Tadpole.mobInteract: frog food (not while age locked), else the bucket.
            Species::Tadpole => {
                item == "minecraft:water_bucket"
                    || !m.extra.age_locked && m.kind.food.iter().any(|f| f.as_str() == item)
            }
            // Armadillo.brushOffScute fails on a baby, so its brush falls
            // through to FAIL (scared) or Mob.mobInteract's PASS.
            Species::Armadillo => brush && !baby,
            // ZombieVillager.mobInteract: CONSUME for a golden apple.
            Species::ZombieVillager => item == "minecraft:golden_apple",
            // Creeper.mobInteract: CREEPER_IGNITERS.
            Species::Creeper => {
                matches!(item, "minecraft:flint_and_steel" | "minecraft:fire_charge")
            }
            // Piglin.mobInteract on a client: PiglinAi.canAdmire (an adult and
            // barter currency; the client's brain holds no admiring memories),
            // unless getArmPose is ADMIRING_ITEM (a loved off-hand item, and
            // not dancing).
            Species::Piglin => {
                !baby
                    && stack.is_some_and(|s| self.piglin_currency(s))
                    && (m.extra.scratch[0] > 0
                        || !m.extra.off_hand_id().is_some_and(|o| self.piglin_loved(o)))
            }
            _ => false,
        }
    }
    /// `Entity.isVehicle` on a remote client: the local player, a recorded
    /// rider or passenger from `SetPassengers`, or any live mob mounted on `m`.
    fn remote_mob_is_vehicle(&self, m: &Mob) -> bool {
        let passenger_vehicles = self
            .remote
            .as_ref()
            .into_iter()
            .flat_map(|r| r.passenger_vehicles.values().map(|seat| seat.vehicle));
        mob_has_remote_passenger(
            m.id,
            self.riding,
            m.extra.rider,
            passenger_vehicles,
            &self.mobs,
        )
    }
    /// `TamableAnimal.isOwnedBy` for this client's player: the synched
    /// `DATA_OWNERUUID_ID` against the profile it logged in with.
    fn remote_owns(&self, m: &Mob) -> bool {
        self.remote.as_ref().is_some_and(|r| {
            m.extra.owner == Some(horizon_client::lan::playerdata::uuid_ints(r.profile()))
        })
    }
    /// Whether that answer is `InteractionResult.SUCCESS`, the only result that
    /// swings the hand: `CONSUME` ends the click without one. An adult animal's
    /// food (`Animal.mobInteract`), a zombie villager's golden apple, a
    /// sheep's shears (the server alone checks `readyForShearing`) and dye of
    /// the colour its wool already has answer
    /// CONSUME on a client, and a horse's or panda's food SUCCESS_SERVER
    /// (#9437). A tame wolf, cat or parrot sitting down is SUCCESS.
    pub(super) fn remote_mob_swings(&self, i: usize, hand: Hand) -> bool {
        let Some(m) = self.mobs.get(i).filter(|m| m.alive()) else {
            return false;
        };
        let stack = match hand {
            Hand::Main => self.stack_in(self.selected),
            Hand::Off => self.offhand.as_ref(),
        };
        let item = stack.map_or("", |s| &*s.item);
        // NameTagItem.interactLivingEntity: only a named tag answers (SUCCESS);
        // an unnamed one passes on to the trader's trading (SUCCESS_SERVER).
        if m.species() == Species::WanderingTrader && item == "minecraft:name_tag" {
            return stack.is_some_and(|s| s.custom_name().is_some());
        }
        let dist_sq = self
            .player
            .as_ref()
            .map_or(f64::INFINITY, |p| p.position.distance_squared(m.position));
        let sheep = match stack {
            Some(s) if m.species() == Species::Sheep => {
                sheep_dye::answer(m, self.sheep_held(s), true)
            }
            _ => Answer::Passed,
        };
        // A new colour is SUCCESS, also from a dye that a sheep eats.
        if matches!(sheep, Answer::Dyed(_)) {
            return true;
        }
        mob_swings(m, item, dist_sq, sheep == Answer::Consumed)
    }
    /// `AbstractHorse.handleEating` (`Llama`'s and `Camel`'s too) on this
    /// client's copy: a baby fed something that ages it draws one happy
    /// villager particle. The server draws it on its own level only, so no
    /// packet brings it.
    pub(super) fn remote_feed_particles(&mut self, i: usize, hand: Hand) {
        let Some(m) = self.mobs.get(i).filter(|m| m.alive()) else {
            return;
        };
        let stack = match hand {
            Hand::Main => self.stack_in(self.selected),
            Hand::Off => self.offhand.as_ref(),
        };
        let item = stack.map_or("", |s| &*s.item);
        if !ages_on_food(m, item) {
            return;
        }
        let id = m.id;
        self.particles_around_mob(
            id,
            "happy_villager",
            horizon_client::particles::Burst::HORSE_EATING,
        );
    }
}

/// `Pig` / `Strider.mobInteract` on a client: an unsaddled adult takes a
/// saddle even while occupied (`Equippable.equipOnTarget`); a saddled one
/// nobody rides is mounted when not sneaking (`!isVehicle()`).
fn steerable_takes(baby: bool, saddled: bool, occupied: bool, sneaking: bool, item: &str) -> bool {
    (!baby && !saddled && item == "minecraft:saddle") || (saddled && !sneaking && !occupied)
}

/// `Entity.isVehicle` on a remote client: the local player, a recorded rider
/// or `SetPassengers` entry, or any live mob mounted on `mount_id`.
fn mob_has_remote_passenger(
    mount_id: u32,
    riding: Option<u32>,
    recorded_rider: Option<u32>,
    passenger_vehicles: impl IntoIterator<Item = u32>,
    mobs: &[Mob],
) -> bool {
    riding == Some(mount_id)
        || recorded_rider.is_some()
        || passenger_vehicles.into_iter().any(|v| v == mount_id)
        || mobs
            .iter()
            .any(|o| o.alive() && !o.removed && o.extra.mount == Some(mount_id))
}

/// `AbstractNautilus.mobInteract` on a client: its food is answered while the
/// nautilus takes it (taming items for an untamed adult, its food once tamed),
/// and a tame adult answers every click because that is the mount.
fn nautilus_takes(food: bool, tame: bool, baby: bool) -> bool {
    food || (tame && !baby)
}

/// `IronGolem.mobInteract`: an iron ingot heals 25 and only answers SUCCESS when
/// that changed the health, so a full golem leaves the click to the item.
fn iron_golem_takes(item: &str, health: f32, max_health: f32) -> bool {
    item == "minecraft:iron_ingot" && health < max_health
}

/// `CopperGolem.mobInteract` on a client: an empty hand makes the golem throw
/// what it holds, and shears answer only when `readyForShearing`. Honeycomb and
/// axes return `PASS` here because the waxing and scraping run on the server.
fn copper_golem_takes(item: &str, shears: bool, holding: bool, shearable: bool) -> bool {
    (item.is_empty() && holding) || (shears && shearable)
}

/// `AbstractHorse.handleEating` (and the llama and camel variants): this
/// mouthful is the one that ages the baby up, which is the same moment the
/// level draws one happy villager particle.
///
/// `handleEating` gates both on `isBaby() && !isAgeLocked()` — a locked baby
/// does not grow, and the particle goes with the growth.
pub(super) fn ages_on_food(m: &Mob, item: &str) -> bool {
    if m.extra.age_locked || item.is_empty() {
        return false;
    }
    // Tadpole.feed draws the same particle on both sides; a tadpole is never
    // `isBaby`, its age counts up to the frog.
    if m.species() == Species::Tadpole {
        return m.kind.food.iter().any(|f| f.as_str() == item);
    }
    if !m.is_baby() {
        return false;
    }
    match m.species() {
        // Llama.handleEating: wheat 10, hay 90.
        s if llama::is_llama(s) => matches!(item, "minecraft:wheat" | "minecraft:hay_block"),
        // Camel.handleEating: its food ages it by 10.
        Species::Camel => m.kind.food.iter().any(|f| f.as_str() == item),
        // AbstractHorse.handleEating: every food but the red mushroom.
        Species::Horse | Species::Donkey | Species::Mule => matches!(
            item,
            "minecraft:wheat"
                | "minecraft:sugar"
                | "minecraft:hay_block"
                | "minecraft:apple"
                | "minecraft:carrot"
                | "minecraft:golden_carrot"
                | "minecraft:golden_apple"
                | "minecraft:enchanted_golden_apple"
        ),
        _ => false,
    }
}

/// A tame parrot: `Parrot.isFood` is false, so `Animal.mobInteract` never
/// takes its #parrot_food (only an untamed one's is taken, by its taming).
fn tame_parrot(m: &Mob) -> bool {
    m.species() == Species::Parrot && m.extra.tame
}

/// What a wolf's, cat's or parrot's `mobInteract` answers on a client for an
/// item no earlier check took (leads, name tags, spawn eggs, age locks and an
/// `Animal`'s food answer first). `owner` is `isOwnedBy(player)`; `tag` is
/// whether the item is in `#wolf_collar_dyes` (a wolf)
/// or `#parrot_poisonous_food` (a parrot); `dye_color` is the held
/// stack's effective `minecraft:dye` component colour. A PASS lets the client
/// go on to the held item (`Minecraft.startUseItem`).
fn tamable_takes(m: &Mob, owner: bool, tag: bool, dye_color: Option<u8>) -> bool {
    // A wolf collar-dye item of the collar's own colour (or with no dye
    // component) falls through without sitting, as the server's dye branch passes.
    let collar_blocked = tag && dye_color.is_none_or(|c| c == m.extra.color);
    match m.species() {
        // Wolf.mobInteract: an untamed wolf's bone is tamed on the server only
        // (`!isClientSide`). A tame one: the owner's collar dye of another
        // colour, armor, repair and sitting are all SUCCESS; one of the
        // collar's own colour falls to `super.mobInteract`'s PASS without
        // sitting. Anybody else's click reaches `super.mobInteract`: PASS.
        Species::Wolf => m.extra.tame && owner && !collar_blocked,
        // Cat.mobInteract: the whole tame branch is `if (isOwnedBy(player))`,
        // ending in sitting down (SUCCESS) — a same-colour or colourless
        // collar-dye item falls through to that sit, unlike the wolf's.
        Species::Cat => m.extra.tame && owner,
        // Parrot.mobInteract: #parrot_poisonous_food is SUCCESS on any parrot;
        // otherwise only its owner's click on a tame one that isn't flying
        // (`isFlying` is `!onGround`) sits it.
        Species::Parrot => tag || m.extra.tame && owner && m.on_ground,
        _ => false,
    }
}

/// [`Game::remote_mob_swings`] for mob `m` and the held `item`, the player's
/// feet `dist_sq` (squared) from the mob's.
fn mob_swings(m: &Mob, item: &str, dist_sq: f64, sheep_consumes: bool) -> bool {
    // Sheep.mobInteract: shears, sheared or not, and its own colour's dye.
    if sheep_consumes {
        return false;
    }
    let food = m.kind.food.iter().any(|f| f.as_str() == item);
    let hurt = m.health < m.attrs.max_health;
    match m.species() {
        // AbstractHorse.fedFood (Camel's, Llama's too): SUCCESS_SERVER,
        // which swings on the server's side only.
        s if food
            && (equine::is_equine(s)
                || llama::is_llama(s)
                || matches!(s, Species::Camel | Species::CamelHusk)) =>
        {
            return false;
        }
        // Panda.mobInteract: getting up off its back is SUCCESS, and its
        // bamboo answers SUCCESS_SERVER.
        Species::Panda if panda::is_on_back(m) => return true,
        Species::Panda if food => return false,
        // WanderingTrader.mobInteract: trading answers SUCCESS_SERVER, and so
        // does a spawn egg (Mob.checkAndHandleImportantInteractions). A lead is
        // CONSUME on the client (Entity.interact: a trader can't be leashed), so
        // nothing swings; a named name tag is decided by the caller.
        Species::WanderingTrader if item != "minecraft:name_tag" => return false,
        // Cat.mobInteract: food tames an untamed cat, and heals a hurt
        // tame one: SUCCESS before Animal.mobInteract is reached.
        Species::Cat if food && (!m.extra.tame || hurt) => return true,
        // Wolf.mobInteract: food heals a hurt tame wolf (SUCCESS).
        Species::Wolf if food && m.extra.tame && hurt => return true,
        // Parrot.mobInteract: a wild parrot fed #parrot_food returns SUCCESS
        // on the client too, so the arm swings before the server answers.
        Species::Parrot if food && !m.extra.tame => return true,
        // Ocelot.mobInteract: `temptGoal` is made in registerGoals, which a
        // client's Mob never runs, so its null passes the tempt check. Food
        // for an ocelot that doesn't trust yet, from closer than 3 blocks, is
        // SUCCESS; farther, or once trusting, Animal.mobInteract.
        Species::Ocelot if food && !m.extra.trusting && dist_sq < 9.0 => return true,
        // Bee.mobInteract: a flower with a getBeeInteractionEffect (a wither
        // rose, an open eyeblossom) is SUCCESS on both sides.
        Species::Bee
            if food && matches!(item, "minecraft:wither_rose" | "minecraft:open_eyeblossom") =>
        {
            return true;
        }
        _ => {}
    }
    // Animal.mobInteract: a baby's food is SUCCESS, since it ages up; an
    // adult's is CONSUME, as only the server knows whether it can breed.
    if m.kind.flags.animal
        && !matches!(m.species(), Species::Nautilus | Species::ZombieNautilus)
        && !tame_parrot(m)
        && food
    {
        return m.is_baby() && !m.extra.age_locked;
    }
    // A tame wolf, cat or parrot sits or stands up for its owner, and a
    // parrot's poisonous food is fed: SUCCESS, so it swings (a pet that isn't
    // the player's passes in `tamable_takes` and never gets here).
    // ZombieVillager.mobInteract: a golden apple cures it on the server (CONSUME).
    m.species() != Species::ZombieVillager || item != "minecraft:golden_apple"
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn mob(kind: &str) -> Option<Mob> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            return None;
        }
        let data = horizon_client::mobs::MobTypes::load(&root).ok()?;
        let kind = Arc::new(data.types.get(kind)?.clone());
        Some(Mob::new(
            1,
            kind,
            horizon_core::geometry::Vec3::new(0.0, 4.0, 0.0),
            0.0,
        ))
    }

    /// Tamables' and horses' own `mobInteract` answer before `Animal.mobInteract`'s
    /// CONSUME (#9450): sitting down and healing are SUCCESS, a horse's food
    /// SUCCESS_SERVER.
    #[test]
    fn only_a_client_success_swings_the_hand() {
        let Some(mut wolf) = mob("minecraft:wolf") else {
            return;
        };
        wolf.extra.tame = true;
        assert!(
            mob_swings(&wolf, "", 0.0, false),
            "a tame wolf sits: SUCCESS.withoutItem"
        );
        assert!(
            !mob_swings(&wolf, "minecraft:beef", 0.0, false),
            "full health: Animal's CONSUME"
        );
        wolf.health = wolf.attrs.max_health - 1.0;
        assert!(
            mob_swings(&wolf, "minecraft:beef", 0.0, false),
            "hurt: Wolf.feed is SUCCESS"
        );
        let mut cat = mob("minecraft:cat").unwrap();
        assert!(
            mob_swings(&cat, "minecraft:cod", 0.0, false),
            "taming: SUCCESS"
        );
        cat.extra.tame = true;
        assert!(
            !mob_swings(&cat, "minecraft:cod", 0.0, false),
            "tame, full health: CONSUME"
        );
        assert!(mob_swings(&cat, "", 0.0, false), "a tame cat sits: SUCCESS");
        let mut parrot = mob("minecraft:parrot").unwrap();
        parrot.extra.tame = true;
        assert!(
            mob_swings(&parrot, "", 0.0, false),
            "a tame parrot sits: SUCCESS"
        );
        let horse = mob("minecraft:horse").unwrap();
        assert!(
            !mob_swings(&horse, "minecraft:apple", 0.0, false),
            "AbstractHorse.fedFood: SUCCESS_SERVER"
        );
        let cow = mob("minecraft:cow").unwrap();
        assert!(
            !mob_swings(&cow, "minecraft:wheat", 0.0, false),
            "adult: CONSUME"
        );
        let sheep = mob("minecraft:sheep").unwrap();
        assert!(
            !mob_swings(&sheep, "minecraft:shears", 0.0, true),
            "Sheep: CONSUME"
        );
    }

    /// `Ocelot.mobInteract` and `Bee.mobInteract` answer SUCCESS on a client
    /// before `Animal.mobInteract`'s CONSUME (#20741): an ocelot's fish while it
    /// doesn't trust and the player is within 3 blocks, a bee's wither rose or
    /// open eyeblossom.
    #[test]
    fn feeding_an_ocelot_or_a_bee_its_effect_flower_swings() {
        let Some(mut ocelot) = mob("minecraft:ocelot") else {
            return;
        };
        assert!(
            mob_swings(&ocelot, "minecraft:cod", 4.0, false),
            "near: SUCCESS"
        );
        assert!(
            !mob_swings(&ocelot, "minecraft:cod", 9.0, false),
            "3 blocks away: Animal's CONSUME"
        );
        ocelot.extra.trusting = true;
        assert!(
            !mob_swings(&ocelot, "minecraft:salmon", 4.0, false),
            "trusting: CONSUME"
        );
        let bee = mob("minecraft:bee").unwrap();
        assert!(mob_swings(&bee, "minecraft:wither_rose", 0.0, false));
        assert!(mob_swings(&bee, "minecraft:open_eyeblossom", 0.0, false));
        assert!(
            !mob_swings(&bee, "minecraft:dandelion", 0.0, false),
            "no effect: Animal's CONSUME"
        );
    }

    /// `Wolf`, `Cat` and `Parrot.mobInteract` (#20732): a tame pet passes a
    /// click that isn't its owner's, so the held snowball is thrown, and a
    /// flying parrot passes its owner's too.
    #[test]
    fn a_pet_takes_only_its_owners_click() {
        let Some(mut wolf) = mob("minecraft:wolf") else {
            return;
        };
        assert!(!tamable_takes(&wolf, true, false, None), "untamed");
        wolf.extra.tame = true;
        assert!(tamable_takes(&wolf, true, false, None), "the owner sits it");
        assert!(!tamable_takes(&wolf, false, false, None), "someone else");
        // Red collar (14): a tagged item whose dye component is red passes,
        // one carrying blue takes the click to dye, and a tagged item with
        // no dye component at all never sits the wolf.
        wolf.extra.color = 14;
        assert!(
            !tamable_takes(&wolf, true, true, Some(14)),
            "the collar's own colour passes"
        );
        assert!(
            tamable_takes(&wolf, true, true, Some(11)),
            "a new colour, from the component of a custom tagged item"
        );
        assert!(
            !tamable_takes(&wolf, true, true, None),
            "a tagged item with no dye component does not sit it"
        );
        let mut cat = mob("minecraft:cat").unwrap();
        cat.extra.tame = true;
        cat.extra.color = 14;
        assert!(tamable_takes(&cat, true, false, None));
        assert!(!tamable_takes(&cat, false, false, None));
        // Unlike the wolf, a cat's same-colour or colourless collar-dye item
        // falls through to sitting (SUCCESS), as vanilla's branch does.
        assert!(
            tamable_takes(&cat, true, true, Some(14)),
            "the cat collar's own colour still sits it"
        );
        assert!(
            tamable_takes(&cat, true, true, Some(11)),
            "a cat's new colour, from the component"
        );
        assert!(
            tamable_takes(&cat, true, true, None),
            "a tagged item with no dye component still sits the cat"
        );
        let mut parrot = mob("minecraft:parrot").unwrap();
        parrot.extra.tame = true;
        parrot.on_ground = true;
        assert!(tamable_takes(&parrot, true, false, None));
        assert!(!tamable_takes(&parrot, false, false, None));
        parrot.on_ground = false;
        assert!(!tamable_takes(&parrot, true, false, None), "flying");
        assert!(
            tamable_takes(&parrot, false, true, None),
            "poisonous food, anybody's"
        );
        assert!(
            mob_swings(&parrot, "minecraft:wheat_seeds", 0.0, false),
            "a tame parrot's seeds sit it: SUCCESS, not Animal's CONSUME"
        );
    }

    /// `AbstractNautilus.mobInteract` (#8595): an untamed adult takes its taming
    /// items only, and a tame adult is mounted by any click.
    #[test]
    fn a_nautilus_answers_its_food_and_a_tame_one_is_ridden() {
        assert!(
            !nautilus_takes(false, false, false),
            "untamed, taming item missing"
        );
        assert!(nautilus_takes(true, false, false), "a taming item");
        assert!(
            nautilus_takes(false, true, false),
            "a tame adult is mounted"
        );
        assert!(!nautilus_takes(false, true, true), "a baby is not mounted");

        // `AbstractNautilus.isFood`: taming items while untamed, its food after.
        let Some(mut m) = mob("minecraft:nautilus") else {
            return;
        };
        let taming = vec!["minecraft:pufferfish".to_string()];
        m.extra.age = 0;
        m.extra.tame = false;
        assert!(nautilus::is_food(&m, "minecraft:pufferfish", &taming));
        assert!(
            !nautilus::is_food(&m, "minecraft:cod", &taming),
            "cod tames nothing"
        );
        m.extra.tame = true;
        assert!(
            nautilus::is_food(&m, "minecraft:cod", &taming),
            "a tame one eats cod"
        );
    }

    /// `IronGolem.mobInteract` and `CopperGolem.mobInteract` (#8630): the click
    /// has to end on the golem, or the client goes on to use the item and turns
    /// to the off hand.
    #[test]
    fn the_golems_answer_the_click() {
        assert!(iron_golem_takes("minecraft:iron_ingot", 50.0, 100.0));
        assert!(
            !iron_golem_takes("minecraft:iron_ingot", 100.0, 100.0),
            "full"
        );
        assert!(
            !iron_golem_takes("minecraft:stick", 50.0, 100.0),
            "not ingot"
        );

        assert!(
            copper_golem_takes("", false, true, false),
            "takes its item back"
        );
        assert!(
            !copper_golem_takes("", false, false, false),
            "nothing to take"
        );
        assert!(
            copper_golem_takes("minecraft:shears", true, false, true),
            "shears"
        );
        assert!(
            !copper_golem_takes("minecraft:shears", true, false, false),
            "no flower"
        );
        assert!(
            !copper_golem_takes("minecraft:honeycomb", false, false, true),
            "waxing is server-only"
        );
        assert!(
            !copper_golem_takes("minecraft:iron_axe", false, false, true),
            "scraping too"
        );
    }

    /// `AbstractHorse.handleEating` draws the particle only while the baby can
    /// still grow: `isBaby() && !isAgeLocked()` (#8590).
    #[test]
    fn a_locked_baby_draws_no_happy_villager() {
        let Some(mut horse) = mob("minecraft:horse") else {
            return;
        };
        horse.extra.age = -24000;
        assert!(ages_on_food(&horse, "minecraft:wheat"));
        horse.extra.age_locked = true;
        assert!(!ages_on_food(&horse, "minecraft:wheat"), "locked");
        horse.extra.age_locked = false;
        horse.extra.age = 0;
        assert!(!ages_on_food(&horse, "minecraft:wheat"), "adult");
        horse.extra.age = -24000;
        assert!(!ages_on_food(&horse, "minecraft:red_mushroom"), "no food");

        if let Some(mut llama) = mob("minecraft:llama") {
            llama.extra.age = -24000;
            assert!(ages_on_food(&llama, "minecraft:hay_block"));
            llama.extra.age_locked = true;
            assert!(!ages_on_food(&llama, "minecraft:hay_block"), "locked llama");
        }
        if let Some(mut camel) = mob("minecraft:camel")
            && camel.kind.food.iter().any(|f| f == "minecraft:cactus")
        {
            camel.extra.age = -24000;
            assert!(ages_on_food(&camel, "minecraft:cactus"));
            camel.extra.age_locked = true;
            assert!(!ages_on_food(&camel, "minecraft:cactus"), "locked camel");
        }
    }

    /// `Tadpole.feed` draws its particle on the client too, though a tadpole
    /// is never a baby; an age-locked one is not fed (#8554).
    #[test]
    fn a_tadpole_fed_a_slime_ball_draws_happy_villager() {
        let Some(mut tadpole) = mob("minecraft:tadpole") else {
            return;
        };
        assert!(!tadpole.is_baby());
        assert!(ages_on_food(&tadpole, "minecraft:slime_ball"));
        assert!(!ages_on_food(&tadpole, "minecraft:wheat"), "not frog food");
        tadpole.extra.age_locked = true;
        assert!(!ages_on_food(&tadpole, "minecraft:slime_ball"), "locked");
    }

    /// `Pig` / `Strider.mobInteract` (#23111): an occupied mount (by local
    /// player, another player from `SetPassengers` / `extra.rider`, or a live
    /// mob passenger) refuses another rider while still allowing saddling on
    /// an unsaddled adult.
    #[test]
    fn occupied_pig_and_strider_refuse_second_rider_but_allow_saddling() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("entity-types.json"),
            r#"{"minecraft:pig":{},"minecraft:strider":{}}"#,
        )
        .unwrap();
        let catalog = horizon_world::attributes::entity::Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION, "attributes": [], "entities": {}
        }))
        .unwrap();
        let mut types =
            horizon_client::mobs::MobTypes::load_for_server(dir.path(), &catalog).unwrap();
        let pig_kind = Arc::new(types.types.remove("minecraft:pig").unwrap());
        let strider_kind = Arc::new(types.types.remove("minecraft:strider").unwrap());

        for (mount_id, kind) in [(10, pig_kind.clone()), (11, strider_kind)] {
            let mount = Mob::new(mount_id, kind, horizon_core::geometry::Vec3::ZERO, 0.0);
            let no_vehicles = std::iter::empty::<u32>();

            // Unoccupied saddled mount accepts boarding when not sneaking.
            assert!(!mob_has_remote_passenger(
                mount.id,
                None,
                None,
                no_vehicles.clone(),
                std::slice::from_ref(&mount)
            ));
            assert!(steerable_takes(false, true, false, false, ""));
            assert!(
                !steerable_takes(false, true, false, true, ""),
                "sneaking passes"
            );

            // Occupied by another player via recorded rider (`m.extra.rider`).
            assert!(mob_has_remote_passenger(
                mount.id,
                None,
                Some(99),
                no_vehicles.clone(),
                std::slice::from_ref(&mount)
            ));
            // Occupied by another player via `SetPassengers` (`passenger_vehicles`).
            assert!(mob_has_remote_passenger(
                mount.id,
                None,
                None,
                [mount.id],
                std::slice::from_ref(&mount)
            ));
            // Occupied by local player (`self.riding`).
            assert!(mob_has_remote_passenger(
                mount.id,
                Some(mount.id),
                None,
                no_vehicles.clone(),
                std::slice::from_ref(&mount)
            ));

            // Occupied by a live mob passenger; a dead or removed mob does not occupy it.
            let mut rider_mob = Mob::new(
                mount_id + 100,
                pig_kind.clone(),
                horizon_core::geometry::Vec3::ZERO,
                0.0,
            );
            rider_mob.extra.mount = Some(mount.id);
            assert!(mob_has_remote_passenger(
                mount.id,
                None,
                None,
                no_vehicles.clone(),
                &[mount.clone(), rider_mob.clone()]
            ));
            rider_mob.removed = true;
            assert!(!mob_has_remote_passenger(
                mount.id,
                None,
                None,
                no_vehicles.clone(),
                &[mount.clone(), rider_mob]
            ));

            // Occupied saddled mount refuses another rider and refuses another saddle.
            assert!(!steerable_takes(false, true, true, false, ""));
            assert!(!steerable_takes(
                false,
                true,
                true,
                false,
                "minecraft:saddle"
            ));

            // Occupied unsaddled adult still takes a saddle (even while sneaking); baby does not.
            assert!(steerable_takes(
                false,
                false,
                true,
                false,
                "minecraft:saddle"
            ));
            assert!(steerable_takes(
                false,
                false,
                true,
                true,
                "minecraft:saddle"
            ));
            assert!(!steerable_takes(
                true,
                false,
                true,
                false,
                "minecraft:saddle"
            ));
        }
    }
}
