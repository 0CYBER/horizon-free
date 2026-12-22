//! `/recipe`, `/damage`, `/rotate`, `/swing`, `/playsound`, `/stopsound`,
//! `/particle`, `/attribute`, `/ride`, `/spreadplayers` and `/serverpack`.
use super::{Arg, Context, Game, R, Target, err, wrap_degrees};
use crate::game::living_attributes::AttributeWrite;
use crate::game::minecarts::CartHit;
use crate::game::vehicle_teleport::TeleportMotion;
use horizon_client::{
    mobs::{Damage, DamageKind, MobEvent, NamedDamage, Who, finalize, spawn_rules},
    text::{self, Text},
};
use horizon_core::geometry::trig;
use horizon_core::nbt::Tag;
use horizon_core::random::RandomSource;
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::attribute_map::ValueKind;
use horizon_world::damage_source::Catalog as DamageCatalog;

#[cfg(test)]
#[path = "playsound_command_tests.rs"]
mod playsound_command_tests;

/// Queue bookkeeping for synchronous command damage, preserving prior requests
/// and unrelated events. The existing game policy handles each extracted request.
fn take_new_reinforcements(events: &mut Vec<MobEvent>, queued: usize) -> Vec<(u32, Who)> {
    let mut requests = Vec::new();
    let mut index = 0;
    events.retain(|event| {
        let new = index >= queued;
        index += 1;
        if new && let MobEvent::Reinforcements { mob, target } = event {
            requests.push((*mob, *target));
            false
        } else {
            true
        }
    });
    requests
}

fn num(n: impl std::fmt::Display) -> Text {
    Text::literal(n.to_string())
}
/// `UUID.nameUUIDFromBytes`: MD5, version 3, IETF variant.
fn name_uuid_from_bytes(bytes: &[u8]) -> u128 {
    let mut h = horizon_protocol::crypto::md5(bytes);
    h[6] = (h[6] & 0x0f) | 0x30;
    h[8] = (h[8] & 0x3f) | 0x80;
    u128::from_be_bytes(h)
}
/// `ChatFormatting`-free float text as `Component.translatable` prints a `double`.
fn java_double_text(v: f64) -> Text {
    Text::literal(horizon_core::java_number::double_to_string(v))
}
/// `SpawnArmorTrimsCommand.VANILLA_TRIM_PATTERNS`.
const VANILLA_TRIM_PATTERNS: [&str; 18] = [
    "minecraft:sentry",
    "minecraft:dune",
    "minecraft:coast",
    "minecraft:wild",
    "minecraft:ward",
    "minecraft:eye",
    "minecraft:vex",
    "minecraft:tide",
    "minecraft:snout",
    "minecraft:rib",
    "minecraft:spire",
    "minecraft:wayfinder",
    "minecraft:shaper",
    "minecraft:silence",
    "minecraft:raiser",
    "minecraft:host",
    "minecraft:flow",
    "minecraft:bolt",
];
/// `SpawnArmorTrimsCommand.VANILLA_TRIM_MATERIALS`.
const VANILLA_TRIM_MATERIALS: [&str; 11] = [
    "minecraft:quartz",
    "minecraft:iron",
    "minecraft:netherite",
    "minecraft:redstone",
    "minecraft:copper",
    "minecraft:gold",
    "minecraft:emerald",
    "minecraft:diamond",
    "minecraft:lapis",
    "minecraft:amethyst",
    "minecraft:resin",
];
/// `Util.createIndexLookup(order)`: a name's place in `order`, -1 outside it.
fn trim_order(order: &[&str], name: &str) -> i32 {
    order
        .iter()
        .position(|&n| n == name)
        .map_or(-1, |at| at as i32)
}
/// Every `.json` under `dir`, recursively: a trim id may be nested, as in
/// `example:armor/coast` under `trim_pattern/armor/`.
fn trim_json_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            trim_json_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "json") {
            out.push(path);
        }
    }
}

/// `ParticleArgument`'s refusal, for an options value the `/particle`
/// execution cannot decode: the codec's own message, never a silent success.
fn particle_invalid_options(
    registries: &horizon_client::command::args::Registries,
    ty: horizon_client::particles::ParticleType,
    opts: &Option<horizon_core::nbt::Compound>,
) -> horizon_client::command::CommandError {
    use horizon_client::particles::ParticleType;
    let tag = Tag::Compound(opts.clone().unwrap_or_default());
    let message = horizon_client::command::args::particle_options(&ty.id(), &tag, registries)
        .err()
        .unwrap_or_else(|| {
            let first = match ty {
                ParticleType::Block
                | ParticleType::BlockCrumble
                | ParticleType::BlockMarker
                | ParticleType::FallingDust
                | ParticleType::DustPillar => "block_state",
                ParticleType::Item => "item",
                ParticleType::Trail => "target",
                ParticleType::Vibration => "destination",
                ParticleType::Geyser
                | ParticleType::GeyserPlume
                | ParticleType::GeyserBase
                | ParticleType::GeyserPoof => "water_blocks",
                ParticleType::Dust
                | ParticleType::EntityEffect
                | ParticleType::TintedLeaves
                | ParticleType::Flash => "color",
                ParticleType::DustColorTransition => "from_color",
                ParticleType::SculkCharge => "roll",
                ParticleType::Shriek => "delay",
                _ => "",
            };
            if first.is_empty() {
                "Not a number".to_owned()
            } else {
                format!(
                    "No key {first} in MapLike[{}]",
                    horizon_client::snbt::to_snbt(&tag)
                )
            }
        });
    err("particle.invalidOptions", &[&message])
}

/// Whether `ty`'s options codec requires its fields: without them there is
/// no particle to draw, so `/particle` reports the codec's refusal instead.
fn particle_needs_options(ty: horizon_client::particles::ParticleType) -> bool {
    use horizon_client::particles::ParticleType;
    matches!(
        ty,
        ParticleType::Trail
            | ParticleType::Vibration
            | ParticleType::Geyser
            | ParticleType::GeyserPlume
            | ParticleType::GeyserBase
            | ParticleType::GeyserPoof
            | ParticleType::Dust
            | ParticleType::DustColorTransition
            | ParticleType::EntityEffect
            | ParticleType::TintedLeaves
            | ParticleType::Flash
            | ParticleType::SculkCharge
            | ParticleType::Shriek
    )
}

impl Game<'_> {
    // ---- /recipe -----------------------------------------------------------

    /// Learnable recipes and registered hidden crafting kinds for `/recipe` resolution.
    pub(super) fn learnable_recipes(&self) -> Vec<String> {
        let index = &self.stations().recipe_index;
        index
            .ids()
            .filter(|id| {
                !index.special(id)
                    || matches!(
                        self.recipes().recipe(id),
                        Some(horizon_client::crafting::Recipe::Mod(_))
                    )
            })
            .cloned()
            .collect()
    }
    pub(super) fn cmd_recipe(&mut self, id: &str, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::recipe::recipe(self, id, ctx)
    }

    /// ServerRecipeBook.addRecipes/removeRecipes for the player in place: how
    /// many recipe book displays changed (a transmute recipe has one per
    /// material count).
    pub(in crate::game) fn change_recipes(&mut self, give: bool, recipes: &[String]) -> i32 {
        let (recipes, custom_count) = self.change_mod_crafting_recipes(give, recipes);
        if give {
            return custom_count + self.award_recipes(&recipes) as i32;
        }
        let index = &world_stations!(self).recipe_index;
        let removed = self.level.recipe_book.remove_recipes(index, &recipes);
        let count = custom_count + removed.len() as i32;
        if count != 0 {
            self.invalidate_mod_book_placement_knowledge();
        }
        // A network player's client drops them from its book.
        if self.lan_acting.is_some() && !removed.is_empty() {
            self.guest_packets.push(C::RecipeBookRemove(
                horizon_protocol::packets::recipes::RecipeBookRemove { ids: removed },
            ));
        }
        count
    }

    // ---- /damage ----------------------------------------------------------------

    /// The `DamageKind` of a damage type id, for the sources the engine's own
    /// hurt paths take (`DamageCommand`'s, `EntityRef::hurt`'s and a mod
    /// effect's). A type the engine has no kind of its own for keeps its
    /// registry id and tags as a `DamageKind::Named`.
    pub(in crate::game) fn damage_kind(catalog: &DamageCatalog, ty: &str) -> DamageKind {
        match ty.trim_start_matches("minecraft:") {
            "player_attack" => DamageKind::PlayerAttack,
            "mace_smash" => DamageKind::MaceSmash,
            "spear" => DamageKind::Spear,
            "mob_attack" => DamageKind::MobAttack,
            "mob_attack_no_aggro" => DamageKind::MobAttackNoAggro,
            "arrow" => DamageKind::Arrow,
            "trident" => DamageKind::Trident,
            "thrown" | "mob_projectile" => DamageKind::Thrown,
            "fireball" | "unattributed_fireball" => DamageKind::Fireball,
            "wither_skull" => DamageKind::WitherSkull,
            "explosion" | "player_explosion" | "bad_respawn_point" => DamageKind::Explosion,
            "fall" | "ender_pearl" | "fly_into_wall" => DamageKind::Fall,
            "on_fire" => DamageKind::OnFire,
            "in_fire" => DamageKind::InFire,
            "hot_floor" => DamageKind::HotFloor,
            "campfire" => DamageKind::Campfire,
            "lava" => DamageKind::Lava,
            "drown" => DamageKind::Drown,
            "dry_out" => DamageKind::DryOut,
            "magic" | "indirect_magic" => DamageKind::Magic,
            // `DamageCommand.damage`: keep `dragonBreath` and its `#no_knockback` tag.
            "dragon_breath" => DamageKind::Named(horizon_client::mobs::NamedDamage::new(
                "minecraft:dragon_breath",
                horizon_client::mobs::NamedDamage::BYPASSES_ARMOR
                    | horizon_client::mobs::NamedDamage::PANIC_CAUSES
                    | horizon_client::mobs::NamedDamage::NO_KNOCKBACK,
            )),
            "sting" => DamageKind::Sting,
            "cactus" => DamageKind::Cactus,
            "sweet_berry_bush" => DamageKind::SweetBerryBush,
            "freeze" => DamageKind::Freeze,
            "in_wall" => DamageKind::InWall,
            "thorns" => DamageKind::Thorns,
            "cramming" => DamageKind::Cramming,
            "falling_anvil" => DamageKind::FallingAnvil,
            "falling_block" => DamageKind::FallingBlock,
            "fireworks" => DamageKind::Fireworks,
            "generic_kill" => DamageKind::GenericKill,
            "lightning_bolt" => DamageKind::LightningBolt,
            "out_of_world" => DamageKind::OutOfWorld,
            "outside_border" => DamageKind::OutsideBorder,
            "sonic_boom" => DamageKind::SonicBoom,
            "spit" => DamageKind::Spit,
            "stalagmite" => DamageKind::Stalagmite,
            "starve" => DamageKind::Starve,
            "sulfur_cube_hot" => DamageKind::SulfurCubeHot,
            "wind_charge" => DamageKind::WindCharge,
            "wither" => DamageKind::Wither,
            "generic" => DamageKind::Generic,
            _ => {
                NamedDamage::registered(catalog, ty).map_or(DamageKind::Generic, DamageKind::Named)
            }
        }
    }
    /// `DamageCommand.damage`: apply its source and report an accepted hit.
    pub(super) fn cmd_damage(&mut self, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let amount = match ctx.get("amount") {
            Some(Arg::Float(a)) => *a,
            _ => 0.0,
        };
        let ty = match ctx.get("damageType") {
            Some(Arg::Resource(t)) => t.clone(),
            _ => "minecraft:generic".into(),
        };
        let by = match ctx.get("entity") {
            Some(Arg::Entity(_)) => self.entities(ctx, "entity", false)?.first().copied(),
            _ => None,
        };
        let cause = match ctx.get("cause") {
            Some(Arg::Entity(_)) => self.entities(ctx, "cause", false)?.first().copied(),
            _ => None,
        };
        let from = match ctx.get("location") {
            Some(Arg::Coords(_)) => self.position_arg(ctx, "location"),
            _ => by.and_then(|t| self.target_position(t)),
        };
        // Destruction can remove the target before its success message is built.
        let discarded_name = matches!(
            target,
            Target::Item(_)
                | Target::Boat(_)
                | Target::Cart(_)
                | Target::Frame(_)
                | Target::Painting(_)
                | Target::Cushion(_)
        )
        .then(|| self.target_name(target));
        let hurt = self.hurt_target(target, amount, &ty, by, cause, from);
        if !hurt {
            return Err(err("commands.damage.invulnerable", &[]));
        }
        let name = discarded_name.unwrap_or_else(|| self.target_name(target));
        self.feedback(Text::translate(
            "commands.damage.success",
            &[
                Text::literal(horizon_core::java_number::float_to_string(amount)),
                name,
            ],
        ));
        Ok(1)
    }

    /// `DamageCommand.damage`'s routing, the engine's one damage entry by
    /// kind: the player and mob hurt paths (the direct and causing entity
    /// and the source position kept, the death message and thorns credited
    /// to the causing one), the item, vehicle, dragon and crystal branches.
    /// False when the kind refuses the damage. `EntityRef::hurt` (arismoko/horizon#924)
    /// enters here too — there is no second damage pipeline.
    pub(in crate::game) fn hurt_target(
        &mut self,
        target: Target,
        amount: f32,
        ty: &str,
        by: Option<Target>,
        cause: Option<Target>,
        from: Option<[f64; 3]>,
    ) -> bool {
        // Check the world's damage registry before a target-specific path can
        // mutate state or map the source to a DamageKind.
        if self.health_resources.damage.id(ty).is_none() {
            return false;
        }
        let mut attack = self.entity_attack(cause.or(by), by);
        // A guest acting as @s occupies the local player slot. `attack_of`
        // only supplies the world's owner UUID for that slot.
        if attack.living_cause == Some(Who::Player) && attack.player_uuid.is_none() {
            let guest = match cause.or(by) {
                Some(Target::Guest(conn)) => Some(conn),
                _ => self.lan_acting,
            };
            attack.player_uuid = self.player_uuid_of(guest);
        }
        // A projectile named as the direct entity lends its compound as a shot one does.
        if let Some(shot @ (Target::Projectile(_) | Target::Trident(_))) = by {
            attack.direct_nbt = self
                .predicate_nbt(|g| g.command_target_nbt(shot))
                .map(std::sync::Arc::new);
        }
        self.with_attack(attack, |g| {
            g.hurt_target_from_source(target, amount, ty, by, cause, from)
        })
    }

    /// `DamageCommand.damage` and `DamageSources.explosion`: preserve the
    /// actual classes of the two entities independently of the damage type.
    pub(in crate::game) fn entity_attack(
        &self,
        causing: Option<Target>,
        direct: Option<Target>,
    ) -> horizon_client::health::Attack {
        let attacker = causing.and_then(|t| self.network_entity_id(t));
        let mut attack = self.command_attack(attacker.unwrap_or(0), direct);
        attack.living_cause = match causing {
            Some(Target::Player | Target::Guest(_)) if attacker.is_some() => Some(Who::Player),
            // An armor stand is a LivingEntity attacker: it is recorded like a
            // mob (shared entity id namespace), so the victim saves its UUID
            // as last_hurt_by_mob.
            Some(Target::Mob(id) | Target::Stand(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        attack
    }

    /// `DamageCommand.damage`: an explicit direct entity keeps its actual class and weapon.
    fn command_attack(
        &self,
        attacker: i32,
        direct: Option<Target>,
    ) -> horizon_client::health::Attack {
        let mut attack = self.attack_of(attacker);
        attack.direct = Some(
            direct
                .and_then(|target| self.network_entity_id(target))
                .unwrap_or(0),
        );
        match direct {
            Some(
                Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Stand(_)
                | Target::Dragon(_),
            ) => {
                attack.direct_is_living = true;
            }
            Some(Target::Rocket(id) | Target::Hook(id)) => attack.projectile = Some(id as i32),
            Some(Target::Projectile(id)) => {
                if let Some(shot) = self.creatures.projectiles.iter().find(|shot| shot.id == id) {
                    Self::set_projectile_attack(&mut attack, shot);
                }
            }
            Some(Target::Trident(id)) => {
                if let Some(shot) = self.tridents.iter().find(|shot| shot.id == id) {
                    attack.projectile = Some(id as i32);
                    attack.projectile_is_arrow = true;
                    Self::set_projectile_weapon(&mut attack, Some(&shot.stack));
                }
            }
            _ => {}
        }
        attack
    }

    /// `DamageSource.getDirectEntity` of `/damage ... by`: the type of the `by`
    /// entity (`Some(None)`: no direct entity). `None` when it has no type.
    fn command_direct_type(&self, by: Option<Target>) -> Option<Option<String>> {
        match by {
            None => Some(None),
            Some(t) => {
                let ty = self.target_type(t);
                (!ty.is_empty()).then_some(Some(ty))
            }
        }
    }

    fn hurt_target_from_source(
        &mut self,
        target: Target,
        amount: f32,
        ty: &str,
        by: Option<Target>,
        cause: Option<Target>,
        from: Option<[f64; 3]>,
    ) -> bool {
        match target {
            // The causing mob is the one the hit is credited to; the source
            // position gives the knockback its direction. `DamageCommand` is
            // `hurtServer` only, so the victim's Thorns don't answer it.
            Target::Player | Target::Guest(_) => {
                // `DamageSource(type, by, cause)`: the death message names the
                // causing entity, else the direct one. A mob is noted by
                // `hurt_player_from`, a player here.
                let named = match cause.or(by) {
                    Some(t @ (Target::Player | Target::Guest(_))) => Some(self.target_name(t)),
                    _ => None,
                };
                let attacker = match cause.or(by) {
                    Some(Target::Mob(i)) => Some(Some(i)),
                    _ => Some(None),
                };
                // `DamageSource.isCreativePlayer`: a creative player's hit
                // passes the victim's invulnerability (arismoko/horizon#916).
                let creative_source = self.creative_source_of(cause.or(by));
                // resolvePlayerResponsibleForDamage: remember the causing player's UUID.
                let by_player = match cause.or(by) {
                    Some(Target::Player) => self.lan_acting,
                    Some(Target::Guest(conn)) => Some(conn),
                    _ => None,
                }
                .and_then(|conn| self.command_guest(conn))
                .map(|g| crate::game::combat::PlayerCredit(g.uuid));
                let now = self.world.game_time;
                let attack = self.current_attack();
                self.for_player(target, |g| {
                    g.with_attack(attack, |g| {
                        // Player.hurtServer's `abilities.invulnerable`, which
                        // `#bypasses_invulnerability` passes.
                        if g.spectator() && !g.bypasses_invulnerability(ty) {
                            return false;
                        }
                        if let Some(name) = named {
                            g.note_direct_entity(ty, name);
                        }
                        let hurt = g.hurt_player_from(amount, from, ty, attacker, creative_source);
                        if hurt && let Some(credit) = by_player {
                            g.combat.note_hurt_by_player(credit, now);
                        }
                        hurt
                    })
                })
                .unwrap_or(false)
            }
            Target::Mob(id) => {
                let attacker = self.combat.attack().living_cause;
                let attacker_species = match attacker {
                    Some(Who::Mob(i)) => self.mobs.iter().find(|m| m.id == i).map(|m| m.species()),
                    _ => None,
                };
                let damage = Damage {
                    kind: Self::damage_kind(&self.health_resources.damage, ty),
                    attacker,
                    from,
                    attacker_species,
                    // The command's cause/by entities are its causing and
                    // direct entities.
                    direct: cause.is_some() || by.is_some(),
                    direct_on_fire: false,
                };
                // `Shulker.hurtServer`: damage tagged `is_projectile` whose direct entity is a shulker
                // bullet is a hit by one, whatever sent it.
                let bullet = matches!(by, Some(Target::Projectile(p)) if self
                    .creatures
                    .projectiles
                    .iter()
                    .any(|q| q.id == p
                        && matches!(q.kind, horizon_client::projectiles::ProjectileKind::ShulkerBullet { .. })))
                    && self.health_resources.damage.id(ty).is_some_and(|kind| {
                        self.health_resources
                            .damage
                            .in_tag(kind, "minecraft:is_projectile")
                    });
                // DamageSource.getEntity is the causing player, even when
                // another client issued the command or supplied the direct entity.
                let guest = match cause.or(by) {
                    Some(Target::Guest(conn)) if self.lan_acting != Some(conn) => Some(conn),
                    _ => None,
                };
                // `DamageSource.getDirectEntity`: the command's `by` entity, which the
                // damage type cannot name (`/damage ... trident by @s` has a player direct).
                let direct_type = self.command_direct_type(by);
                // Keep the source in scope across the replaceable mob damage call.
                let previous_bullet_damage =
                    std::mem::replace(&mut self.command_damage_by_shulker_bullet, bullet);
                let hurt = if let Some(conn) = guest {
                    let attack = self.current_attack();
                    let hurt = self
                        .as_guest(conn, |g| {
                            let hurt =
                                g.with_attack(attack, |g| g.command_damage_mob(id, amount, damage));
                            // `DamageSource.getDirectEntity` as the command built it, for
                            // the death message's advancement and loot views.
                            if hurt
                                && let Some(direct) = &direct_type
                                && let Some(m) = g.mobs.iter_mut().find(|m| m.id == id)
                            {
                                m.last_direct = Some(direct.clone());
                            }
                            hurt
                        })
                        .unwrap_or(false);
                    if hurt && let Some(host) = self.lan.as_mut() {
                        host.mob_players.insert(id, conn);
                    }
                    hurt
                } else {
                    let hurt = self.command_damage_mob(id, amount, damage);
                    if hurt
                        && let Some(direct) = &direct_type
                        && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                    {
                        m.last_direct = Some(direct.clone());
                    }
                    hurt
                };
                self.command_damage_by_shulker_bullet = previous_bullet_damage;
                hurt
            }
            Target::Item(id) => self.hurt_item_entity(id, amount, ty, by, cause.or(by), from),
            Target::Boat(_) | Target::Cart(_) => {
                self.command_damage_vehicle(target, amount, ty, by, cause.or(by), from)
            }
            Target::Dragon(id) => {
                // `DamageSource.getDirectEntity`: the command's `by` entity.
                let direct_type = self.command_direct_type(by);
                let previous = std::mem::replace(
                    &mut self.fight.command_direct,
                    direct_type.map(|ty| (ty, from)),
                );
                let hurt = self.command_damage_dragon(
                    id,
                    amount,
                    ty,
                    Self::damage_kind(&self.health_resources.damage, ty),
                    (
                        by,
                        cause.or(by),
                        from.map(|[x, y, z]| horizon_core::geometry::Vec3::new(x, y, z)),
                    ),
                );
                self.fight.command_direct = previous;
                hurt
            }
            Target::Crystal(id) => self.command_damage_crystal(
                id,
                ty,
                Self::damage_kind(&self.health_resources.damage, ty),
                by,
                cause.or(by),
                from,
            ),
            Target::Stand(id) => self.command_damage_stand(id, ty, cause.or(by)),
            Target::Frame(id) => self.command_damage_frame(id, ty, cause.or(by)),
            Target::Painting(id) => self.command_damage_painting(id, ty, cause.or(by)),
            Target::Cushion(id) => self.command_damage_cushion(id, ty, cause.or(by)),
            _ => false,
        }
    }

    /// `Entity.isInvulnerableToBase` for a hanging decoration: its
    /// `Invulnerable` tag, which `#bypasses_invulnerability` and a creative
    /// player pass. The damage type, when the hit may go on.
    fn hanging_damage_type(
        &self,
        id: u32,
        damage_type: &str,
        creative: bool,
    ) -> Option<horizon_world::damage_source::DamageTypeId> {
        let registry = &self.health_resources.damage;
        let kind = registry.id(damage_type)?;
        let invulnerable = self
            .persist
            .raw
            .get(&id)
            .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Invulnerable"));
        if invulnerable && !creative && !registry.in_tag(kind, "minecraft:bypasses_invulnerability")
        {
            return None;
        }
        Some(kind)
    }

    /// `BlockAttachedEntity.hurtServer`'s `mobGriefing` refusal of a mob's hit.
    fn mob_griefing_refuses(&self, causing: Option<Target>) -> bool {
        !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
    }

    /// `ItemFrame.hurtServer`: a filled frame gives its item up (unless the
    /// source is an explosion, which breaks it whole); a fixed one only gives
    /// way to a creative player or `#bypasses_invulnerability`.
    fn command_damage_frame(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.item_frames.iter().position(|f| f.id == id) else {
            return false;
        };
        let (creative, _) = self.causing_abilities(causing);
        let Some(kind) = self.hanging_damage_type(id, damage_type, creative) else {
            return false;
        };
        if self.item_frames[i].fixed {
            // `ItemFrame.canHurtWhenFixed`, then `BlockAttachedEntity.hurtServer`.
            if (!creative
                && !self
                    .health_resources
                    .damage
                    .in_tag(kind, "minecraft:bypasses_invulnerability"))
                || self.mob_griefing_refuses(causing)
            {
                return false;
            }
            // `ItemFrame.dropItem` does nothing for a fixed frame: its item is
            // removed with the frame, after the break is accepted.
            return self.hit_frame_from(i, true, causing, creative);
        }
        // `ItemFrame.shouldDamageDropItem`: not an explosion, and something held.
        let explosion = self
            .health_resources
            .damage
            .in_tag(kind, "minecraft:is_explosion");
        let with_frame = explosion || self.item_frames[i].item.is_none();
        if with_frame && self.mob_griefing_refuses(causing) {
            return false;
        }
        self.hit_frame_from(i, with_frame, causing, creative)
    }

    /// `BlockAttachedEntity.hurtServer` from `/damage` for a painting:
    /// `Painting.hurtServer` kills it, then `dropItem` drops it.
    fn command_damage_painting(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.paintings.iter().position(|p| p.id == id) else {
            return false;
        };
        let (creative, _) = self.causing_abilities(causing);
        if self
            .hanging_damage_type(id, damage_type, creative)
            .is_none()
            || self.mob_griefing_refuses(causing)
        {
            return false;
        }
        let by_player = matches!(causing, Some(Target::Player | Target::Guest(_)));
        self.break_painting_by(i, by_player, causing)
    }

    /// `Cushion.hurtServer`: refused for a causing player who may not build or
    /// may not interact there, else `BlockAttachedEntity.hurtServer`.
    fn command_damage_cushion(
        &mut self,
        id: u32,
        damage_type: &str,
        causing: Option<Target>,
    ) -> bool {
        let Some(i) = self.cushions.iter().position(|c| c.id == id) else {
            return false;
        };
        let (creative, may_build) = self.causing_abilities(causing);
        if self
            .hanging_damage_type(id, damage_type, creative)
            .is_none()
            || self.mob_griefing_refuses(causing)
        {
            return false;
        }
        let pos = self.cushions[i].pos;
        if matches!(causing, Some(Target::Player | Target::Guest(_)))
            && (!may_build
                || !self.may_interact_at(horizon_core::position::BlockPos::new(
                    pos[0], pos[1], pos[2],
                )))
        {
            return false;
        }
        self.break_cushion_by(i, causing);
        true
    }

    /// `VehicleEntity.hurtServer`: report acceptance even when the vehicle survives.
    /// `by` is the `DamageSource`'s direct entity, `causing` its causing entity.
    fn command_damage_vehicle(
        &mut self,
        target: Target,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let registry = &self.health_resources.damage;
        let Some(kind) = registry.id(damage_type) else {
            return false;
        };
        let creative = self.creative_source_of(causing);
        let id = match target {
            Target::Boat(id) | Target::Cart(id) => id,
            _ => return false,
        };
        let vanilla = self.saved_refuses_damage(id, damage_type, creative);
        let ignites = registry.in_tag(kind, "minecraft:is_fire")
            || registry.in_tag(kind, "minecraft:is_explosion");
        let entity_kind = match target {
            Target::Boat(_) => self
                .boats
                .iter()
                .find(|b| b.id == id)
                .map(|b| b.entity_type()),
            Target::Cart(_) => self
                .carts
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.kind.id().to_owned()),
            _ => None,
        };
        let Some(entity_kind) = entity_kind else {
            return false;
        };
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => {
                crate::game::native_entities::target_id(target).map_or(0, |id| id as i32)
            }
            None => 0,
        };
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing: entity_id(causing),
            direct: entity_id(direct),
            position,
        };
        if crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id as i32, &entity_kind, source),
            vanilla,
        ) {
            return false;
        }
        match target {
            Target::Boat(_) => self.boats.iter().position(|b| b.id == id).is_some_and(|i| {
                self.hurt_boat_result(i, amount, creative, causing)
                    .is_some()
            }),
            Target::Cart(_) => self.carts.iter().position(|c| c.id == id).is_some_and(|i| {
                self.hurt_cart_result(
                    i,
                    amount,
                    creative,
                    ignites,
                    CartHit::command(direct, causing),
                )
            }),
            _ => false,
        }
    }

    /// `DamageCommand.damage`: retain the accepted hit's player context and run
    /// `Zombie.hurtServer`'s reinforcement requests before the command returns.
    /// Health-changing hits also raise their damage vibration before return.
    pub(super) fn command_damage_mob(&mut self, id: u32, amount: f32, damage: Damage) -> bool {
        let attack = self.combat.attack();
        let by_shulker_bullet = self.command_damage_by_shulker_bullet;
        let mut reinforcements = Vec::new();
        let mut health_changed = false;
        let mut dealt = (0, 0);
        let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
            let queued = m.outbox.len();
            let old_health = m.health;
            m.dealt_resisted = 0;
            m.dealt_absorbed = 0;
            let hurt = m.damage(
                crate::game::entity::damage_level_of!(self, attack),
                amount,
                damage,
            );
            dealt = (
                std::mem::take(&mut m.dealt_resisted),
                std::mem::take(&mut m.dealt_absorbed),
            );
            health_changed = hurt && m.health != old_health;
            if hurt && by_shulker_bullet {
                horizon_client::mobs::shulker::hit_by_bullet(m);
            }
            if hurt {
                reinforcements = take_new_reinforcements(&mut m.outbox, queued);
            }
            hurt
        });
        self.settle_creaking_hurt(id);
        // `getDamageAfterMagicAbsorb` and `actuallyHurt` credit the causing `ServerPlayer`
        // (`by <player>`), the player in place here, with what Resistance and absorption took.
        if damage.attacker == Some(Who::Player) {
            self.award_dealt_stats(dealt.0, dealt.1);
        }
        if hurt {
            self.resolve_player_responsible(id, damage);
            if damage.attacker == Some(Who::Player) {
                self.remember_mob_player_credit(id);
                if let Some(host) = self.lan.as_mut() {
                    match self.lan_acting {
                        Some(conn) => {
                            host.mob_players.insert(id, conn);
                        }
                        None => {
                            host.mob_players.remove(&id);
                        }
                    }
                }
            }
            if health_changed {
                self.mob_damage_event(id);
            }
        }
        for (mob, target) in reinforcements {
            self.call_reinforcements(mob, target);
        }
        // Enderman.hurtServer's teleport, refused hit or not, before the command returns.
        if let Err(e) = self.settle_hurt_teleports() {
            log::warn!("Horizon: /damage: enderman teleport: {e}");
        }
        hurt
    }

    // ---- /rotate and /swing -----------------------------------------------------------

    pub(super) fn cmd_rotate(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::rotate::rotate(self, ctx)
    }
    pub(super) fn cmd_swing(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::swing::swing(self, ctx)
    }

    /// `ServerPackCommand.pushPack`/`popPack`: the packet goes to every
    /// connection, with no feedback and a 0 result. A push without a uuid
    /// names the pack `UUID.nameUUIDFromBytes` of the url's bytes, and
    /// without a hash its hash is empty; `ClientboundResourcePackPushPacket`
    /// refuses a hash over 40 UTF-16 code units, so nothing is sent then —
    /// the failure is `command.failed` with that message as hover, as
    /// `Commands`' catch prints a thrown `IllegalArgumentException`.
    pub(super) fn cmd_serverpack(&mut self, id: &str, ctx: &Context) -> R<i32> {
        use horizon_protocol::packets::configuration::{ResourcePackPop, ResourcePackPush};

        let packet = if id == "serverpack.push" {
            let url = match ctx.get("url") {
                Some(Arg::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let hash = match ctx.get("hash") {
                Some(Arg::Str(s)) => s.clone(),
                _ => String::new(),
            };
            let hash_len = hash.encode_utf16().count();
            if hash_len > 40 {
                let hover = text::Style {
                    hover: Some(std::sync::Arc::new(Text::literal(format!(
                        "Hash is too long (max 40, was {hash_len})"
                    )))),
                    ..text::Style::default()
                };
                return Err(horizon_client::command::CommandError::new(
                    Text::tr("command.failed", &[]).with_style(&hover),
                ));
            }
            let pack_id = match ctx.get("uuid") {
                Some(Arg::Str(s)) => horizon_core::text::parse_java_uuid(s)
                    .unwrap_or_else(|| name_uuid_from_bytes(url.as_bytes())),
                _ => name_uuid_from_bytes(url.as_bytes()),
            };
            C::ResourcePackPush(ResourcePackPush {
                id: pack_id,
                url,
                hash,
                required: false,
                prompt: None,
            })
        } else {
            let pack_id = match ctx.get("uuid") {
                Some(Arg::Str(s)) => horizon_core::text::parse_java_uuid(s),
                _ => None,
            };
            // `popPack` always names a uuid (`Optional.of`); fail rather
            // than pop every pack if it is ever missing here.
            let Some(pack_id) = pack_id else {
                return Err(err("command.failed", &[]));
            };
            C::ResourcePackPop(ResourcePackPop { id: Some(pack_id) })
        };
        // ServerPackCommand.sendToAllConnections: every player in play. The
        // acting player's copy queues with their other packets, as in
        // `play_sound_to`.
        let acting = self.lan_acting;
        let Some(host) = &self.lan else {
            return Ok(0);
        };
        let conns: Vec<u32> = host.hub.online_players().map(|g| g.conn).collect();
        for conn in conns {
            if Some(conn) == acting {
                self.guest_packets.push(packet.clone());
            } else {
                host.hub.send_to(conn, &packet);
            }
        }
        Ok(0)
    }

    // ---- /spawn_armor_trims (development builds) ------------------------------------

    /// The `trim_pattern` or `trim_material` entries under the resources
    /// root, in namespace and file order: each id with its description.
    fn trim_registry_entries(&self, dir: &str) -> Vec<(String, Text)> {
        let mut out = Vec::new();
        let data = self.options.resources.join("data");
        let Ok(namespaces) = std::fs::read_dir(&data) else {
            return out;
        };
        let mut namespaces: Vec<_> = namespaces
            .flatten()
            .filter(|e| e.path().is_dir())
            .collect();
        namespaces.sort_by_key(|e| e.file_name());
        for ns in namespaces {
            let ns = ns.file_name().to_string_lossy().into_owned();
            let dir_path = data.join(&ns).join(dir);
            let mut files = Vec::new();
            trim_json_files(&dir_path, &mut files);
            files.sort();
            for path in files {
                let Ok(rel) = path.strip_prefix(&dir_path) else {
                    continue;
                };
                let rel_lossy = rel.to_string_lossy();
                let Some(rel) = rel_lossy.strip_suffix(".json") else {
                    continue;
                };
                let id = format!("{ns}:{}", rel.replace('\\', "/"));
                let description = std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|v| v.get("description").cloned())
                    .map(|v| horizon_client::scoreboard::comp_text(&v))
                    .unwrap_or_else(|| Text::literal(id.clone()));
                out.push((id, description));
            }
        }
        out
    }

    /// `SpawnArmorTrimsCommand.spawnArmorTrims`: a grid of armor stands
    /// around the executing player, each wearing one equippable item with
    /// one trim material and pattern. The stands wearing the first
    /// equippable item are named for their trim and stay visible; the rest
    /// are invisible.
    pub(super) fn cmd_spawn_armor_trims(&mut self, id: &str, ctx: &Context) -> R<i32> {
        use horizon_items::equipment::{CHEST, FEET, HEAD, LEGS};
        use horizon_items::item_data::trim::Holder;

        // `getPlayerOrException`, evaluated before the pattern lookup.
        self.implied(true)?;
        let mut materials = self.trim_registry_entries("trim_material");
        materials.sort_by_key(|(name, _)| trim_order(&VANILLA_TRIM_MATERIALS, name));
        let mut patterns = self.trim_registry_entries("trim_pattern");
        patterns.sort_by_key(|(name, _)| trim_order(&VANILLA_TRIM_PATTERNS, name));
        if id == "spawn_armor_trims.pattern" {
            let wanted = match ctx.get("pattern") {
                Some(Arg::Resource(name)) => name.clone(),
                _ => String::new(),
            };
            // `ResourceKeyArgument.getRegistryKey`: an unregistered pattern fails.
            let Some(at) = patterns.iter().position(|(name, _)| name == &wanted) else {
                return Err(horizon_client::command::CommandError::new(Text::literal(
                    format!("Invalid pattern {wanted}"),
                )));
            };
            let only = patterns.remove(at);
            patterns = vec![only];
        }
        // `findEquippableItemsWithAssets`: a humanoid-armor slot and an
        // equipment asset, in the item registry's order.
        let equippable: Vec<(String, usize)> = {
            let items = self.items();
            let mut out = Vec::new();
            for item in &items.registry_order {
                let Some(info) = items.get(item) else {
                    continue;
                };
                let Some(slot) = info.equip_slot.as_deref() else {
                    continue;
                };
                if !info
                    .equip_asset
                    .as_deref()
                    .is_some_and(|asset| !asset.is_empty())
                {
                    continue;
                }
                let slot = match slot {
                    "head" => HEAD,
                    "chest" => CHEST,
                    "legs" => LEGS,
                    "feet" => FEET,
                    _ => continue,
                };
                out.push((item.to_string(), slot));
            }
            out
        };
        let pos = self.source_position();
        let yaw = self.source_rotation()[0];
        // `Direction.getNearest(yRot)`: BY_2D south, west, north, east.
        let (dx, dz) = match ((yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4) {
            0 => (0, 1),
            1 => (-1, 0),
            2 => (0, -1),
            _ => (1, 0),
        };
        let origin = [
            pos[0].floor() as i32 + dx * 5,
            pos[1].floor() as i32,
            pos[2].floor() as i32 + dz * 5,
        ];
        for (material_index, (material, material_desc)) in materials.iter().enumerate() {
            let material_style = material_desc
                .spans
                .first()
                .map(|s| s.style.clone())
                .unwrap_or_default();
            for (pattern_index, (pattern, pattern_desc)) in patterns.iter().enumerate() {
                let trim = (
                    Holder::Named(material.as_str().into()),
                    Holder::Named(pattern.as_str().into()),
                );
                for (item_index, (item, slot)) in equippable.iter().enumerate() {
                    let at = horizon_core::geometry::Vec3::new(
                        f64::from(origin[0]) + 0.5 - item_index as f64 * 3.0,
                        f64::from(origin[1]) + 0.5 + material_index as f64 * 3.0,
                        f64::from(origin[2]) + 0.5 + pattern_index as f64 * 10.0,
                    );
                    self.next_entity += 1;
                    let (_, uuid) = horizon_client::mobs::living_random();
                    self.persist.uuids.insert(self.next_entity, uuid);
                    let mut stand =
                        horizon_client::entities::ArmorStand::new(self.next_entity, at, 180.0);
                    stand.no_gravity = true;
                    let mut stack = horizon_client::items::ItemStack::new(item, 1);
                    stack.data_mut().trim = Some(trim.clone());
                    stand.equipment.set(*slot, Some(stack));
                    if item_index == 0 {
                        stand.custom_name = Some(
                            pattern_desc
                                .clone()
                                .with_style(&material_style)
                                .append(Text::literal(" & "))
                                .append(material_desc.clone()),
                        );
                        stand.name_visible = true;
                    } else {
                        stand.invisible = true;
                    }
                    self.armor_stands.push(stand);
                }
            }
        }
        self.feedback(Text::literal(
            "Armorstands with trimmed armor spawned around you",
        ));
        Ok(1)
    }

    // ---- sounds -----------------------------------------------------------------------

    pub(super) fn cmd_playsound(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::sound::playsound(self, ctx)
    }
    /// `ClientboundSoundPacket` to one player: a guest's connection is sent
    /// it; the window's own player plays it. `/playsound` and a native mod's
    /// `PlayerRef::play_sound` both send through here.
    pub(in crate::game) fn play_sound_to(
        &mut self,
        t: Target,
        sound: &str,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
        source: usize,
        seed: i64,
    ) {
        let guest = match t {
            Target::Guest(conn) => Some(conn),
            _ => self.lan_acting,
        };
        match guest.and_then(|conn| Some((conn, self.lan.as_ref()?))) {
            Some((conn, host)) => {
                let packet = host
                    .hub
                    .sound_packet(sound, at, volume, pitch, source as i32, seed);
                if t == Target::Player {
                    self.guest_packets.push(packet);
                } else {
                    host.hub.send_to(conn, &packet);
                }
            }
            None => {
                // PlaySoundCommand sends one packet per target and never a
                // level sound: this client's own player plays it from the
                // same seed, and it is not captured for the guests.
                let capture = self.audio.capture.take();
                self.audio
                    .play_seeded(sound, Some(at), volume, pitch, seed, Some(source));
                self.audio.capture = capture;
            }
        }
    }
    /// `StopSoundCommand`: each target's connection gets the packet; the
    /// window's own player stops its sounds. `/stopsound` and a native mod's
    /// `PlayerRef::stop_sound` both send through here.
    pub(in crate::game) fn stop_sound_for(
        &mut self,
        targets: &[Target],
        sound: Option<&str>,
        source: Option<usize>,
    ) {
        let packet = C::StopSound(play::StopSound {
            source: source.map(|s| s as i32),
            sound: sound.map(str::to_owned),
        });
        for &t in targets {
            match t {
                Target::Player if self.lan_acting.is_some() => {
                    self.guest_packets.push(packet.clone());
                }
                Target::Player => self.audio.stop_sounds(sound, source),
                Target::Guest(conn) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, &packet);
                    }
                }
                _ => {}
            }
        }
    }
    pub(super) fn cmd_stopsound(&mut self, ctx: &Context) -> R<i32> {
        horizon_gameplay::commands::sound::stopsound(self, ctx)
    }

    // ---- /particle ----------------------------------------------------------------------

    pub(super) fn cmd_particle(&mut self, ctx: &Context) -> R<i32> {
        use horizon_client::particles::{ParticleOptions, ParticleType};
        let Some(Arg::Str(spec)) = ctx.get("name").cloned() else {
            return Ok(0);
        };
        // ParticleArgument: `id` then optional SNBT options (`dust{color:[1,0,0],scale:2}`).
        let (name, options_text) = match spec.find('{') {
            Some(i) => (&spec[..i], &spec[i..]),
            None => (spec.as_str(), ""),
        };
        let ty = ParticleType::from_name(name).ok_or_else(|| err("particle.notFound", &[&name]))?;
        let opts = match horizon_client::command::snbt::parse_fully(options_text) {
            Ok(Tag::Compound(c)) if !options_text.is_empty() => Some(c),
            _ => None,
        };
        let field = |key: &str| opts.as_ref().and_then(|c| c.get(&key.into()).cloned());
        // The block state of a block particle, for its packet.
        let mut block_state = None;
        let options = match ty {
            // ItemParticleOption: a bare item id, or a stack template
            // {id, count, components}. The stack rides along for the packet
            // (`ItemParticleOption`'s template), the layers for the local draw.
            ParticleType::Item => {
                let Some(stack) =
                    field("item").and_then(|t| crate::game::potions::item_particle_stack(&t))
                else {
                    return Err(particle_invalid_options(&self.ui.registries, ty, &opts));
                };
                ParticleOptions {
                    item_stack: Some(stack.clone()),
                    ..self.item_particle(&stack)
                }
            }
            ParticleType::ItemSlime | ParticleType::ItemSnowball | ParticleType::ItemCobweb => {
                self.ensure_item_particle_sprites();
                ParticleOptions::simple(ty)
            }
            ParticleType::Block
            | ParticleType::BlockCrumble
            | ParticleType::FallingDust
            | ParticleType::DustPillar
            | ParticleType::BlockMarker => {
                // BlockParticleOption: a block id, or {id, properties}.
                let Some(text) = field("block_state")
                    .as_ref()
                    .and_then(crate::game::potions::block_state_text)
                else {
                    return Err(particle_invalid_options(&self.ui.registries, ty, &opts));
                };
                let mut reader = horizon_client::command::Reader::new(&text);
                let block = horizon_client::command::args::ArgType::BlockState
                    .parse(&mut reader, &self.ui.registries);
                match block {
                    Ok(Arg::Block(b)) => {
                        let state = self.block_state(&b)?;
                        block_state = Some(state);
                        let at = self
                            .position_arg(ctx, "pos")
                            .unwrap_or_else(|| self.source_position())
                            .map(|c| c.floor() as i32);
                        let (sprite, tint) = self
                            .particle_sprite(state, at)
                            .unwrap_or_else(|| ("block/stone".into(), 0xFFFFFF));
                        ParticleOptions::block(ty, sprite, tint)
                    }
                    Ok(_) => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                    Err(e) => return Err(e),
                }
            }
            // Every other type with options decodes its own codec
            // (`ParticleTypes.CODEC`): dust, spells, trail, vibration, sculk
            // charge, shriek, geysers. A type without options keeps the
            // defaults; one whose codec refuses its options (and so would
            // draw nothing) is an error, as `ParticleArgument` reports it.
            _ => match opts.as_ref() {
                None if options_text.is_empty() && !particle_needs_options(ty) => {
                    ParticleOptions::simple(ty)
                }
                None => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                // Options were given and the type's codec refuses them: no
                // particle, whatever the type (`effect`'s all-optional codec
                // included) -- never a default drawn as success.
                Some(c) => match crate::game::potions::particle_options(ty, c) {
                    Some(options) => options,
                    None => return Err(particle_invalid_options(&self.ui.registries, ty, &opts)),
                },
            },
        };
        let pos = self
            .position_arg(ctx, "pos")
            .unwrap_or_else(|| self.source_position());
        // Vec3Argument.getVec3: the spread as given (relative parts from the
        // source), not a position to measure from the source.
        let delta = self.position_arg(ctx, "delta").unwrap_or([0.0; 3]);
        let speed = match ctx.get("speed") {
            Some(Arg::Float(v)) => *v,
            _ => 0.0,
        };
        let count = match ctx.get("count") {
            Some(Arg::Int(c)) => *c,
            _ => 0,
        };
        // ParticleCommand.sendParticles: the viewers it reached, each within
        // 32 blocks (512 with `force`) of the particle's block centre.
        // Without viewers, every player (PlayerList.getPlayers).
        let viewers = if ctx.get("viewers").is_some() {
            self.entities(ctx, "viewers", true)?
        } else {
            let acting = self.lan_acting;
            let guests = self.lan.iter().flat_map(|h| h.hub.online_players());
            self.player
                .as_ref()
                .filter(|_| !self.lan_acting_fake)
                .map(|_| Target::Player)
                .into_iter()
                .chain(
                    guests
                        .filter(|g| Some(g.conn) != acting)
                        .map(|g| Target::Guest(g.conn)),
                )
                .collect()
        };
        let force = ctx.has("force");
        let limit = if force { 512.0 } else { 32.0 };
        let reached: Vec<Target> = viewers
            .into_iter()
            .filter(|&t| {
                self.target_position(t).is_some_and(|p| {
                    let c = p.map(|v| v.floor() + 0.5);
                    (c[0] - pos[0]).powi(2) + (c[1] - pos[1]).powi(2) + (c[2] - pos[2]).powi(2)
                        < limit * limit
                })
            })
            .collect();
        if reached.is_empty() {
            return Err(err("commands.particle.failed", &[]));
        }
        // ServerLevel.sendParticles: each viewer a server serves is sent the
        // particles (the player in place too when it is a guest); the
        // window's own player draws them.
        let packet = self
            .network_particle(&options, block_state)
            .map(|particle| {
                C::LevelParticles(play::LevelParticles {
                    particle,
                    override_limiter: force,
                    always_show: false,
                    pos,
                    dist: delta.map(|d| d as f32),
                    max_speed: [speed; 3],
                    count: count.max(0),
                    randomization: 0,
                })
            });
        let mut local = false;
        for &t in &reached {
            match (t, &packet) {
                (Target::Player, Some(p)) if self.lan_acting.is_some() => {
                    self.guest_packets.push(p.clone());
                }
                (Target::Player, _) => local = true,
                (Target::Guest(conn), Some(p)) => {
                    if let Some(host) = self.lan.as_ref() {
                        host.hub.send_to(conn, p);
                    }
                }
                _ => {}
            }
        }
        let reached = reached.len() as i32;
        if !local {
        } else if count <= 0 {
            // handleParticleEvent, count 0: one particle, the speed times
            // the delta as velocity (both sent as floats, multiplied as floats).
            self.particles
                .create(&options, pos, delta.map(|d| f64::from(speed * d as f32)));
        } else {
            for _ in 0..count {
                let r = self.particles.random();
                let p = [
                    pos[0] + r.next_gaussian() * delta[0],
                    pos[1] + r.next_gaussian() * delta[1],
                    pos[2] + r.next_gaussian() * delta[2],
                ];
                let v = [
                    r.next_gaussian() * f64::from(speed),
                    r.next_gaussian() * f64::from(speed),
                    r.next_gaussian() * f64::from(speed),
                ];
                self.particles.create(&options, p, v);
            }
        }
        self.feedback(Text::translate(
            "commands.particle.success",
            // ParticleCommand.sendParticles: the type's registry key, not the
            // text the player typed.
            &[Text::literal(ty.id())],
        ));
        Ok(reached)
    }

    // ---- /attribute ---------------------------------------------------------------------

    /// The attribute id without `minecraft:`, as the attribute map names it.
    fn attribute_description(attribute: &str) -> Text {
        let short = attribute.trim_start_matches("minecraft:");
        Text::translate(&format!("attribute.name.{short}"), &[])
    }
    /// Read arms follow `AttributeCommand.getAttributeValue` and
    /// `AttributeCommand.getAttributeModifier`: effective values include modeled
    /// transient modifiers; base reads still use the unmodified base.
    pub(super) fn cmd_attribute(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let Some(Arg::Resource(attribute)) = ctx.get("attribute").cloned() else {
            return Ok(0);
        };
        // An unbounded selector reaches every loaded level, so the target may
        // be in another one than the command's (EntitySelector.findEntities,
        // AttributeCommand acting on the entity itself).
        let reply = if matches!(target, Target::Guest(_)) {
            self.for_player(target, |g| {
                g.attribute_in_level(id, ctx, Target::Player, &attribute)
            })
        } else {
            self.in_target_level(target, |g| {
                g.attribute_in_level(id, ctx, target, &attribute)
            })
        }
        .unwrap_or(Ok(None))?;
        // Command success belongs to the issuer, after the actual target's
        // body/level is restored. Internal system messages still use for_player.
        let Some((value, message)) = reply else {
            return Ok(0);
        };
        self.feedback(message);
        Ok(value)
    }
    /// `/attribute` on a target, with the target's own level in place.
    fn attribute_in_level(
        &mut self,
        id: &str,
        ctx: &Context,
        target: Target,
        attribute: &str,
    ) -> R<Option<(i32, Text)>> {
        let name = self.target_name(target);
        let description = Self::attribute_description(attribute);
        let short = attribute.trim_start_matches("minecraft:").to_owned();
        let no_attribute = |name: &Text, d: &Text| {
            text_error(
                "commands.attribute.failed.no_attribute",
                &[name.clone(), d.clone()],
            )
        };
        let scale = match ctx.get("scale") {
            Some(Arg::Double(s)) => *s,
            _ => 1.0,
        };
        let value_arg = match ctx.get("value") {
            Some(Arg::Double(v)) => *v,
            _ => 0.0,
        };
        let modifier_id = match ctx.get("id") {
            Some(Arg::Resource(m)) => m.clone(),
            _ => String::new(),
        };
        match target {
            Target::Player => {
                let Some(player) = self.player.as_mut() else {
                    return Ok(None);
                };
                let Some(key) = player.attributes.key(attribute) else {
                    return Err(no_attribute(&name, &description));
                };
                // Every arm below starts from an instance or a supplier value,
                // and vanilla's `getAttributeInstance` (modifier add/remove,
                // base set), `getEntityWithAttribute` (the gets) and
                // `resetBaseValue` all throw `no_attribute` when the supplier
                // creates none: a player has no `minecraft:follow_range`.
                if !player
                    .attributes
                    .has_attribute(Some(key.clone()))
                    .unwrap_or(false)
                {
                    return Err(no_attribute(&name, &description));
                }
                let unavailable = |_| no_attribute(&name, &description);
                match id {
                    "attribute.get" | "attribute.base.get" => {
                        let kind = if id == "attribute.get" {
                            ValueKind::Computed
                        } else {
                            ValueKind::Base
                        };
                        let v = player
                            .attributes
                            .value(Some(key), kind)
                            .map_err(unavailable)?;
                        let k = if id == "attribute.get" {
                            "commands.attribute.value.get.success"
                        } else {
                            "commands.attribute.base_value.get.success"
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(k, &[description, name, java_double_text(v)]),
                        )))
                    }
                    "attribute.base.set" => {
                        self.write_attribute(target, attribute, AttributeWrite::Base(value_arg))
                            .ok_or_else(|| no_attribute(&name, &description))?;
                        // onAttributeUpdated: a lowered max_health clamps health.
                        if attribute == "minecraft:max_health"
                            && let Some(player) = self.player.as_mut()
                        {
                            let _ = player.clamp_health_to_max();
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.set.success",
                                &[description, name, java_double_text(value_arg)],
                            ),
                        )))
                    }
                    "attribute.base.reset" => {
                        self.write_attribute(target, attribute, AttributeWrite::ResetBase)
                            .ok_or_else(|| no_attribute(&name, &description))?;
                        let v = self
                            .player
                            .as_mut()
                            .and_then(|p| {
                                let v = p.attributes.value(Some(key), ValueKind::Base).ok();
                                if attribute == "minecraft:max_health" {
                                    let _ = p.clamp_health_to_max();
                                }
                                v
                            })
                            .unwrap_or(0.0);
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.reset.success",
                                &[description, name, java_double_text(v)],
                            ),
                        )))
                    }
                    "attribute.modifier.add" => {
                        let added = AttributeWrite::add(
                            &modifier_id,
                            value_arg,
                            command_operation(ctx),
                            true,
                            false,
                        )
                        .and_then(|write| self.write_attribute(target, attribute, write))
                        .ok_or_else(|| no_attribute(&name, &description))?;
                        if !added {
                            return Err(text_error(
                                "commands.attribute.failed.modifier_already_present",
                                &[
                                    Text::literal(modifier_id.clone()),
                                    description.clone(),
                                    name.clone(),
                                ],
                            ));
                        }
                        // onAttributeUpdated: a lowered max_health clamps health.
                        if attribute == "minecraft:max_health"
                            && let Some(player) = self.player.as_mut()
                        {
                            let _ = player.clamp_health_to_max();
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.add.success",
                                &[Text::literal(modifier_id), description, name],
                            ),
                        )))
                    }
                    "attribute.modifier.remove" => {
                        let removed = self.write_attribute(
                            target,
                            attribute,
                            AttributeWrite::Remove(modifier_id.clone()),
                        );
                        if removed != Some(true) {
                            // `getAttributeInstance` creates the instance before
                            // the remove fails: materialize it so a save packs it.
                            if removed == Some(false)
                                && let Some(base) = self.player.as_mut().and_then(|p| {
                                    p.attributes.value(Some(key.clone()), ValueKind::Base).ok()
                                })
                            {
                                let _ = self.write_attribute(
                                    target,
                                    attribute,
                                    AttributeWrite::Base(base),
                                );
                            }
                            return Err(text_error(
                                "commands.attribute.failed.no_modifier",
                                &[
                                    description.clone(),
                                    name.clone(),
                                    Text::literal(modifier_id.clone()),
                                ],
                            ));
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.remove.success",
                                &[Text::literal(modifier_id), description, name],
                            ),
                        )))
                    }
                    _ => {
                        // getAttributeModifier: getEntityWithAttribute checks
                        // hasAttribute, then hasModifier and getModifierValue read
                        // the cached instance or the type's supplier. None of
                        // them calls getInstance, so a failed lookup leaves the
                        // attribute map (and the `attributes` list a save packs)
                        // untouched.
                        if !player
                            .attributes
                            .has_attribute(Some(key.clone()))
                            .map_err(unavailable)?
                        {
                            return Err(no_attribute(&name, &description));
                        }
                        let Some(v) = player
                            .attributes
                            .modifier_value(Some(key), &modifier_id)
                            .ok()
                        else {
                            return Err(text_error(
                                "commands.attribute.failed.no_modifier",
                                &[
                                    description.clone(),
                                    name.clone(),
                                    Text::literal(modifier_id.clone()),
                                ],
                            ));
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(
                                "commands.attribute.modifier.value.get.success",
                                &[
                                    Text::literal(modifier_id),
                                    description,
                                    name,
                                    java_double_text(v),
                                ],
                            ),
                        )))
                    }
                }
            }
            Target::Mob(_) | Target::Stand(_)
                if self.sulfur_archetype_attribute(target, attribute)
                    || !(matches!(target, Target::Mob(_))
                        && finalize::command_attr(short.as_str()).is_some()) =>
            {
                let op = ctx
                    .literals
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "add_value".into());
                self.generic_attribute(
                    target,
                    id,
                    attribute,
                    (&name, &description),
                    (value_arg, scale, &modifier_id, &op),
                )
                .map(Some)
            }
            Target::Mob(mob_id) => {
                let Some(m) = self.mobs.iter().find(|m| m.id == mob_id) else {
                    return Ok(None);
                };
                // The attributes the mob's gameplay reads live in `finalize`;
                // the command edits that store, never a copy of it.
                let Some(attr) = finalize::command_attr(short.as_str())
                    .filter(|a| finalize::default_value(m, *a).is_some())
                else {
                    return Err(no_attribute(&name, &description));
                };
                // `LivingEntity.collectEquipmentChanges` puts the gear's
                // modifiers in the same map, so reads see them too.
                let gear = finalize::equipment_modifiers(
                    m,
                    attr.id(),
                    world_items!(self),
                    &self.stations().enchantments,
                );
                let current = if id == "attribute.base.get" {
                    finalize::base_value(m, attr)
                } else {
                    finalize::value_with_gear(m, attr, &gear)
                };
                let no_modifier = text_error(
                    "commands.attribute.failed.no_modifier",
                    &[
                        description.clone(),
                        name.clone(),
                        Text::literal(modifier_id.clone()),
                    ],
                );
                match id {
                    "attribute.get" | "attribute.base.get" => {
                        let k = if id == "attribute.get" {
                            "commands.attribute.value.get.success"
                        } else {
                            "commands.attribute.base_value.get.success"
                        };
                        Ok(Some((
                            (current * scale) as i32,
                            Text::translate(k, &[description, name, java_double_text(current)]),
                        )))
                    }
                    "attribute.base.set" => {
                        // AttributeInstance keeps the raw base and clamps only the
                        // effective value; the tick's refreshDirtyAttributes clamps Health.
                        self.write_attribute(target, attribute, AttributeWrite::Base(value_arg));
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.set.success",
                                &[description, name, java_double_text(value_arg)],
                            ),
                        )))
                    }
                    "attribute.base.reset" => {
                        self.write_attribute(target, attribute, AttributeWrite::ResetBase);
                        let v = self
                            .mobs
                            .iter()
                            .find(|m| m.id == mob_id)
                            .map_or(0.0, |m| finalize::base_value(m, attr));
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.base_value.reset.success",
                                &[description, name, java_double_text(v)],
                            ),
                        )))
                    }
                    "attribute.modifier.add" => {
                        // AttributeInstance.hasModifier: the gear's modifiers are in the
                        // map too (collectEquipmentChanges); the write refuses the other
                        // ids taken, the modeled transient minecraft:baby included.
                        let added = if gear.iter().any(|(id, _, _)| id == &modifier_id) {
                            Some(false)
                        } else {
                            AttributeWrite::add(
                                &modifier_id,
                                value_arg,
                                command_operation(ctx),
                                true,
                                false,
                            )
                            .and_then(|write| self.write_attribute(target, attribute, write))
                        };
                        if added != Some(true) {
                            return Err(text_error(
                                "commands.attribute.failed.modifier_already_present",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ));
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.add.success",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ),
                        )))
                    }
                    "attribute.modifier.remove" => {
                        let removed = self.write_attribute(
                            target,
                            attribute,
                            AttributeWrite::Remove(modifier_id.clone()),
                        );
                        if removed != Some(true) {
                            if removed == Some(false) {
                                let base = self
                                    .mobs
                                    .iter()
                                    .find(|m| m.id == mob_id)
                                    .map_or(0.0, |m| finalize::made_base(m, attr));
                                let _ = self.write_attribute(
                                    target,
                                    attribute,
                                    AttributeWrite::Base(base),
                                );
                            }
                            return Err(no_modifier);
                        }
                        Ok(Some((
                            1,
                            Text::translate(
                                "commands.attribute.modifier.remove.success",
                                &[Text::literal(modifier_id.clone()), description, name],
                            ),
                        )))
                    }
                    _ => {
                        // The gear's modifier replaced a permanent one of its id
                        // (collectEquipmentChanges). The modeled baby modifier is
                        // transient and absent from the saved store.
                        let amount = gear
                            .iter()
                            .find(|(id, _, _)| id == &modifier_id)
                            .map(|(_, amount, _)| *amount)
                            .or_else(|| finalize::modifier_amount(m, attr, &modifier_id))
                            .or_else(|| {
                                finalize::transient(m, attr)
                                    .filter(|_| modifier_id == "minecraft:baby")
                                    .map(|(amount, _)| amount)
                            });
                        let Some(v) = amount else {
                            return Err(no_modifier);
                        };
                        Ok(Some((
                            (v * scale) as i32,
                            Text::translate(
                                "commands.attribute.modifier.value.get.success",
                                &[
                                    Text::literal(modifier_id.clone()),
                                    description,
                                    name,
                                    java_double_text(v),
                                ],
                            ),
                        )))
                    }
                }
            }
            _ => Err(text_error(
                "commands.attribute.failed.entity",
                std::slice::from_ref(&name),
            )),
        }
    }

    /// The attribute map of a living entity whose attributes Horizon does
    /// not model, created from its type's defaults on first use.
    pub(in crate::game) fn generic_attributes(
        &mut self,
        t: Target,
        attribute: &str,
    ) -> Option<&mut horizon_world::attributes::entity::EntityAttributes> {
        if let Target::Mob(id) = t
            && (matches!(
                attribute,
                "minecraft:armor"
                    | "minecraft:armor_toughness"
                    | "minecraft:max_absorption"
                    // `LivingEntity.travelInAir` reads it every tick.
                    | "minecraft:friction_modifier"
            ) || self.sulfur_archetype_attribute(t, attribute))
        {
            let mob = self.mobs.iter_mut().find(|m| m.id == id)?;
            if mob.extra.armor_attributes.is_none() {
                mob.extra.armor_attributes =
                    self.motion.attributes.create(&mob.kind.id).map(Box::new);
            }
            return mob.extra.armor_attributes.as_deref_mut();
        }
        if !self.cmds.attributes.contains_key(&t) {
            let ty = self.target_type(t);
            let map = self.motion.attributes.create(&ty)?;
            self.cmds.attributes.insert(t, map);
        }
        self.cmds.attributes.get_mut(&t)
    }
    /// A sulfur cube's body archetype attributes live on its own map, beside
    /// the archetype's transient modifiers.
    pub(in crate::game) fn sulfur_archetype_attribute(&self, t: Target, attribute: &str) -> bool {
        let Target::Mob(id) = t else {
            return false;
        };
        horizon_client::mobs::sulfur_cube::ARCHETYPE_ATTRIBUTES.contains(&attribute)
            && self
                .mobs
                .iter()
                .any(|m| m.id == id && m.species() == horizon_client::mobs::Species::SulfurCube)
    }
    /// The base of `attribute` on the target's live map (the record the
    /// save packs), for a mob or an armor stand: a loaded base there beats
    /// the command map's supplier default. None for other targets, or when
    /// the type has no such attribute.
    fn live_attribute_base(&self, target: Target, attribute: &str) -> Option<f64> {
        let catalog = self.motion.attributes.clone();
        match target {
            Target::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id && !m.removed)?;
                m.extra.live.read(
                    &catalog,
                    &m.kind.id,
                    attribute,
                    ValueKind::Base,
                    || {
                        crate::entity_nbt::attribute_entries(m)
                            .into_iter()
                            .map(|(_, entry)| entry)
                            .collect()
                    },
                )
            }
            Target::Stand(id) => {
                let a = self.armor_stands.iter().find(|a| a.id == id)?;
                a.live
                    .read(&catalog, "minecraft:armor_stand", attribute, ValueKind::Base, Vec::new)
            }
            _ => None,
        }
    }
    /// AttributeCommand on a living entity through its generic attribute map.
    fn generic_attribute(
        &mut self,
        target: Target,
        id: &str,
        attribute: &str,
        (name, description): (&Text, &Text),
        (value_arg, scale, modifier_id, op): (f64, f64, &str, &str),
    ) -> R<(i32, Text)> {
        let no_attribute = || {
            text_error(
                "commands.attribute.failed.no_attribute",
                &[name.clone(), description.clone()],
            )
        };
        let no_modifier = || {
            text_error(
                "commands.attribute.failed.no_modifier",
                &[
                    description.clone(),
                    name.clone(),
                    Text::literal(modifier_id),
                ],
            )
        };
        let catalog = self.motion.attributes.clone();
        let key = catalog.id(attribute).ok_or_else(no_attribute)?;
        // A mob's max_absorption counts its Absorption effect's modifier.
        let absorption_bonus = match target {
            Target::Mob(mob) if attribute == "minecraft:max_absorption" => self
                .mobs
                .iter()
                .find(|m| m.id == mob)
                .map(|m| horizon_client::mobs::armor::absorption_bonus(&m.extra.effects)),
            _ => None,
        };
        let gear = match target {
            Target::Mob(mob) => self.mobs.iter().find(|m| m.id == mob).map(|m| {
                let enchantments = &self.stations().enchantments;
                finalize::equipment_modifiers(m, attribute, world_items!(self), enchantments)
            }),
            _ => None,
        };
        // `AttributeCommand.getAttributeInstance` (the base-set and modifier
        // add/remove arms) creates the instance before the write is even
        // tried, so a stand's save packs it (`AttributeMap.pack`) from then
        // on — a failed modifier remove included. The get arms and base
        // reset create none (the map's cached reads; `resetBaseValue` on an
        // absent instance is a no-op). A stand's live map is the one the
        // save packs, so it is the one that registers the instance here.
        if let Target::Stand(stand_id) = target
            && matches!(
                id,
                "attribute.base.set" | "attribute.modifier.add" | "attribute.modifier.remove"
            )
            && catalog.default_base("minecraft:armor_stand", key).is_some()
            && let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == stand_id)
        {
            a.live
                .ensure_instance(&catalog, "minecraft:armor_stand", attribute, Vec::new);
        }
        // A stand's effects put their modifiers on its live map only, so reads
        // and modifier admission take that one.
        let stand = match target {
            Target::Stand(stand_id) => self.armor_stands.iter().find(|a| a.id == stand_id),
            _ => None,
        };
        let live_read = |kind| {
            stand.and_then(|a| {
                a.live
                    .read(&catalog, "minecraft:armor_stand", attribute, kind, Vec::new)
            })
        };
        let live_value = live_read(ValueKind::Computed);
        let live_base = live_read(ValueKind::Base);
        let full_id = if modifier_id.contains(':') {
            modifier_id.to_owned()
        } else {
            format!("minecraft:{modifier_id}")
        };
        let live_modifier = stand
            .and_then(|a| {
                a.live
                    .modifiers(&catalog, "minecraft:armor_stand", attribute, Vec::new)
            })
            .and_then(|list| list.into_iter().find(|m| m.id() == full_id))
            .map(|m| m.amount());
        let map = self
            .generic_attributes(target, attribute)
            .ok_or_else(no_attribute)?;
        if !map.has(key) {
            return Err(no_attribute());
        }
        // LivingEntity.collectEquipmentChanges: reads see the gear's modifiers.
        let mut worn = attribute_gear::with_gear(map, key, gear);
        let (message, args, result) = match id {
            "attribute.get" | "attribute.base.get" => {
                let seen = worn.as_mut().unwrap_or(map);
                let v = if id == "attribute.get"
                    && let Some(bonus) = absorption_bonus
                {
                    horizon_client::mobs::armor::max_absorption_of(&*seen, 0.0, bonus)
                        .ok_or_else(no_attribute)?
                } else if let Some(v) = if id == "attribute.get" {
                    live_value
                } else {
                    live_base
                } {
                    v
                } else if id == "attribute.get" {
                    seen.value(key).map_err(|_| no_attribute())?
                } else {
                    map.base_value(key).map_err(|_| no_attribute())?
                };
                let k = if id == "attribute.get" {
                    "commands.attribute.value.get.success"
                } else {
                    "commands.attribute.base_value.get.success"
                };
                (
                    k,
                    vec![description.clone(), name.clone(), java_double_text(v)],
                    (v * scale) as i32,
                )
            }
            "attribute.base.set" => {
                self.write_attribute(target, attribute, AttributeWrite::Base(value_arg))
                    .ok_or_else(no_attribute)?;
                (
                    "commands.attribute.base_value.set.success",
                    vec![
                        description.clone(),
                        name.clone(),
                        java_double_text(value_arg),
                    ],
                    1,
                )
            }
            "attribute.base.reset" => {
                self.write_attribute(target, attribute, AttributeWrite::ResetBase)
                    .ok_or_else(no_attribute)?;
                let v = self
                    .generic_attributes(target, attribute)
                    .and_then(|map| map.base_value(key).ok())
                    .unwrap_or(0.0);
                (
                    "commands.attribute.base_value.reset.success",
                    vec![description.clone(), name.clone(), java_double_text(v)],
                    1,
                )
            }
            "attribute.modifier.add" => {
                // LivingEntity.collectEquipmentChanges: the gear's modifiers are in the map too.
                let taken_by_gear = worn
                    .as_ref()
                    .is_some_and(|w| w.has_modifier(key, modifier_id));
                let write =
                    AttributeWrite::add(modifier_id, value_arg, operation_named(op), true, false)
                        .ok_or_else(no_attribute)?;
                if taken_by_gear
                    || live_modifier.is_some()
                    || !self
                        .write_attribute(target, attribute, write)
                        .ok_or_else(no_attribute)?
                {
                    return Err(text_error(
                        "commands.attribute.failed.modifier_already_present",
                        &[
                            Text::literal(modifier_id),
                            description.clone(),
                            name.clone(),
                        ],
                    ));
                }
                (
                    "commands.attribute.modifier.add.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                    ],
                    1,
                )
            }
            "attribute.modifier.remove" => {
                // The command map starts from supplier defaults; a loaded
                // non-default base lives on the live map the save packs, so
                // the materialized instance takes its base from there.
                let cmd_base = map.base_value(key).unwrap_or(0.0);
                let base = self
                    .live_attribute_base(target, attribute)
                    .unwrap_or(cmd_base);
                let write = AttributeWrite::Remove(modifier_id.to_owned());
                let mut removed = self.write_attribute(target, attribute, write.clone());
                // An effect's modifier, on the stand's live map alone.
                if removed == Some(false) && live_modifier.is_some() {
                    self.write_live_attributes(target, attribute, write, 0.0);
                    removed = Some(true);
                }
                if removed != Some(true) {
                    if removed == Some(false) {
                        let _ =
                            self.write_attribute(target, attribute, AttributeWrite::Base(base));
                    }
                    return Err(no_modifier());
                }
                (
                    "commands.attribute.modifier.remove.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                    ],
                    1,
                )
            }
            _ => {
                let v = match live_modifier {
                    Some(v) => v,
                    None => worn
                        .as_ref()
                        .unwrap_or(map)
                        .modifier_value(key, modifier_id)
                        .map_err(|_| no_modifier())?,
                };
                (
                    "commands.attribute.modifier.value.get.success",
                    vec![
                        Text::literal(modifier_id),
                        description.clone(),
                        name.clone(),
                        java_double_text(v),
                    ],
                    (v * scale) as i32,
                )
            }
        };
        Ok((result, Text::translate(message, &args)))
    }

    // ---- /ride ----------------------------------------------------------------------------

    pub(super) fn cmd_ride(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let targets = self.entities(ctx, "target", false)?;
        let Some(target) = targets.first().copied() else {
            return Ok(0);
        };
        let name = self.target_name(target);
        // A server player other than the one in place (the console's, a function's or another
        // player's /ride): their riding state is their own, so the command runs as them, as
        // `native_mount` does. In vanilla every ServerPlayer rides alike.
        if let Target::Guest(_) = target {
            return self.ride_guest(id, ctx, target, name);
        }
        if id == "ride.dismount" {
            let Some(v) = self.passenger_vehicle_target(target) else {
                return Err(err("commands.ride.not_riding", &[&name.plain()]));
            };
            let vehicle_name = self.target_name(v);
            match target {
                Target::Player => self.stop_riding(),
                Target::Mob(rider) => self.dismount_mob(rider),
                Target::General(rider) => {
                    if let Some(vehicle) = super::super::native_entities::target_id(v) {
                        self.stop_general_riding(rider, vehicle);
                    }
                }
                _ => {
                    if let Some(id) = super::super::native_entities::target_id(target) {
                        let vehicle = super::super::native_entities::target_id(v);
                        self.unlink_passenger(id);
                        // `HappyGhast.removePassenger` for the rider getting off.
                        if let Some(vehicle) = vehicle {
                            self.happy_ghast_passenger_left(vehicle);
                        }
                    }
                }
            }
            self.feedback(Text::translate(
                "commands.ride.dismount.success",
                &[name, vehicle_name],
            ));
            return Ok(1);
        }
        let vehicles = self.entities(ctx, "vehicle", false)?;
        let Some(vehicle) = vehicles.first().copied() else {
            return Ok(0);
        };
        let vehicle_name = self.target_name(vehicle);
        self.ride_mount(target, vehicle)?;
        self.feedback(Text::translate(
            "commands.ride.mount.success",
            &[name, vehicle_name],
        ));
        Ok(1)
    }

    /// `cmd_ride` for a server player not in place (`Target::Guest`): `RideCommand.dismount` and
    /// `RideCommand.mount` run as that player, through `for_player`.
    fn ride_guest(&mut self, id: &str, ctx: &Context, target: Target, name: Text) -> R<i32> {
        if id == "ride.dismount" {
            let not_riding = || err("commands.ride.not_riding", &[&name.plain()]);
            let vehicle_name = self
                .for_player(target, |g| {
                    let vehicle = g.passenger_vehicle_target(Target::Player)?;
                    let vehicle_name = g.target_name(vehicle);
                    g.stop_riding();
                    Some(vehicle_name)
                })
                .flatten()
                .ok_or_else(not_riding)?;
            self.feedback(Text::translate(
                "commands.ride.dismount.success",
                &[name, vehicle_name],
            ));
            return Ok(1);
        }
        let vehicles = self.entities(ctx, "vehicle", false)?;
        let Some(vehicle) = vehicles.first().copied() else {
            return Ok(0);
        };
        let vehicle_name = self.target_name(vehicle);
        self.for_player(target, |g| g.ride_mount(Target::Player, vehicle))
            .unwrap_or_else(|| {
                Err(err(
                    "commands.ride.mount.failure.generic",
                    &[&name.plain(), &vehicle_name.plain()],
                ))
            })?;
        self.feedback(Text::translate(
            "commands.ride.mount.success",
            &[name, vehicle_name],
        ));
        Ok(1)
    }

    /// `RideCommand.mount` once the targets are known: `target` (the player
    /// in place, a mob or a general entity) rides `vehicle`, as `startRiding(vehicle, true,
    /// true)` forces it (also for `native_mount`).
    pub(in crate::game) fn ride_mount(&mut self, target: Target, vehicle: Target) -> R<()> {
        let name = self.target_name(target);
        let vehicle_name = self.target_name(vehicle);
        if let Some(current) = self.passenger_vehicle_target(target) {
            let current = self.target_name(current);
            return Err(err(
                "commands.ride.already_riding",
                &[&name.plain(), &current.plain()],
            ));
        }
        // RideCommand.mount: `vehicle.getType() == EntityType.PLAYER`, any server player.
        if matches!(vehicle, Target::Player | Target::Guest(_)) {
            return Err(err("commands.ride.mount.failure.cant_ride_players", &[]));
        }
        // getSelfAndPassengers: the vehicle is the target or rides it.
        let mut up = Some(vehicle);
        while let Some(v) = up {
            if v == target {
                return Err(err("commands.ride.mount.failure.loop", &[]));
            }
            up = self.passenger_vehicle_target(v);
        }
        // `target.level() != vehicle.level()`: a selector without a place (`@e[limit=1]`)
        // reaches every loaded level, so the vehicle can be in another one.
        if self.target_entity_level(target) != self.target_entity_level(vehicle) {
            return Err(err("commands.ride.mount.failure.wrong_dimension", &[]));
        }
        let generic = || {
            err(
                "commands.ride.mount.failure.generic",
                &[&name.plain(), &vehicle_name.plain()],
            )
        };
        if self.target_type(vehicle) == "minecraft:marker"
            || !crate::game::spawner::entity_type_saves(&self.target_type(vehicle))
        {
            return Err(generic());
        }
        // Existing simulated seats keep their rules. Other registered entities
        // use Entity.startRiding's forced relationship, not a mob-only stand-in.
        if !matches!(target, Target::Player | Target::General(_))
            && !matches!(vehicle, Target::General(_))
            && (!matches!(target, Target::Mob(_))
                || !matches!(
                    vehicle,
                    Target::Mob(_)
                        | Target::Boat(_)
                        | Target::Cart(_)
                        | Target::Tnt(_)
                        | Target::Cushion(_)
                ))
        {
            let id = crate::game::native_entities::target_id(target).ok_or_else(generic)?;
            let parent = crate::game::native_entities::target_id(vehicle).ok_or_else(generic)?;
            if !self.native_mob_may_ride(id, parent, true) {
                return Err(generic());
            }
            // `HappyGhast.addPassenger`: goggles down for the first rider.
            self.happy_ghast_goggles_down(parent);
            self.link_loaded_passenger(id, parent);
            self.note_started_riding(parent);
            return Ok(());
        }
        if !self.start_riding_target(target, vehicle, true) {
            return Err(err(
                "commands.ride.mount.failure.generic",
                &[&name.plain(), &vehicle_name.plain()],
            ));
        }
        Ok(())
    }

    /// Non-player graph lookup; player/Guest resolution remains with the
    /// existing command helper (the separate Guest repair owns that method).
    pub(in crate::game) fn passenger_vehicle_target(&self, target: Target) -> Option<Target> {
        match super::super::native_entities::target_id(target) {
            Some(id) => self.passenger_vehicle(id).and_then(|parent| {
                self.level_entity(parent as i32)
                    .or_else(|| self.ride_vehicle(target))
            }),
            None => self.ride_vehicle(target),
        }
    }

    /// Entity.getVehicle: the player's mount, or a mob's.
    pub(super) fn ride_vehicle(&self, t: Target) -> Option<Target> {
        let id = match t {
            Target::Player => self.riding?,
            Target::Guest(conn) => self.command_guest(conn)?.vehicle?,
            Target::Mob(id) => self.mobs.iter().find(|m| m.id == id)?.extra.mount?,
            _ => return None,
        };
        Some(if self.boat_object(id).is_some() {
            Target::Boat(id)
        } else if self.cart_object(id).is_some() {
            Target::Cart(id)
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Target::Stand(id)
        } else if self.others.iter().any(|o| o.id == id) {
            Target::Other(id)
        } else {
            Target::Mob(id)
        })
    }
    /// LivingEntity.stopRiding for a mob: off its vehicle
    /// (Entity.removePassenger), then to where the vehicle lets it out
    /// (LivingEntity.dismountVehicle).
    pub(in crate::game) fn dismount_mob(&mut self, rider: u32) {
        self.dismount_mob_with_cart(rider, None, None, false);
    }

    pub(in crate::game) fn dismount_mob_from_cart(
        &mut self,
        rider: u32,
        cart: &super::super::minecarts::Minecart,
    ) {
        self.dismount_mob_with_cart(rider, Some(cart), None, false);
    }

    pub(in crate::game) fn dismount_mob_reentrant(&mut self, rider: u32) {
        self.dismount_mob_with_cart(rider, None, None, true);
    }

    pub(in crate::game) fn dismount_mob_from_removed_vehicle(&mut self, rider: u32, y: f64) {
        self.dismount_mob_with_cart(rider, None, Some(y), false);
    }

    fn dismount_mob_with_cart(
        &mut self,
        rider: u32,
        cart: Option<&super::super::minecarts::Minecart>,
        removed_y: Option<f64>,
        notified: bool,
    ) {
        let Some(v) = self
            .mob_object(rider)
            .filter(|mob| !mob.removed)
            .and_then(|mob| mob.extra.mount)
        else {
            return;
        };
        if cart.is_some_and(|cart| cart.id != v) {
            return;
        }
        if !notified && !self.native_mob_may_ride(rider, v, false) {
            return;
        }
        // A callback can remove or remount the rider. Do not overwrite its decision.
        if self
            .mob_object(rider)
            .is_none_or(|mob| mob.removed || mob.extra.mount != Some(v))
        {
            return;
        }
        if let Some(mob) = self.mob_object_mut(rider) {
            mob.extra.mount = None;
        }
        self.unlink_passenger(rider);
        // `HappyGhast.removePassenger` for a mob rider getting off.
        self.happy_ghast_passenger_left(v);
        let remaining = self
            .mob_objects()
            .filter(|m| m.extra.mount == Some(v))
            .min_by_key(|m| (m.extra.vehicle_order, m.id))
            .map(|m| m.id);
        if let Some(vehicle) = self.mob_object_mut(v) {
            vehicle.extra.rider = remaining;
        }
        let setdown = if let Some(y) = removed_y {
            self.mob_object(rider).map(|mob| {
                (
                    self.removed_vehicle_dismount_point(
                        mob.position,
                        f64::from(mob.width()),
                        f64::from(mob.height()),
                        y,
                    ),
                    None,
                )
            })
        } else {
            match cart.filter(|cart| cart.id == v) {
                Some(cart) => self
                    .mob_object(rider)
                    .and_then(|rider| self.cart_dismount_point_from(cart, rider)),
                None => self.mob_dismount_setdown(v, rider),
            }
        };
        let (at, pose) = match setdown {
            Some((at, pose)) => (Some(at), pose),
            None => (None, None),
        };
        let Some(m) = self.mob_object_mut(rider) else {
            return;
        };
        let at = at.unwrap_or(m.position);
        m.extra.passenger = false;
        m.extra.boarding_cooldown = super::super::boat_passengers::BOARDING_COOLDOWN;
        // `setPos` after `removePassenger`: a shulker lands centred on its block.
        let at = horizon_client::mobs::shulker::server_dismount_pos(m, at);
        m.position = at;
        m.previous = at;
        // `setPose`: the dismount pose the vehicle's search fit.
        if let Some(pose) = pose {
            horizon_client::mobs::riders::apply_dismount_pose(m, pose.into());
        }
        self.snap_mob_passengers(rider);
        self.release_removed_vehicle(v);
    }
    /// Where `dismount_mob` sets object `rider` down off the vehicle `v`: None when
    /// `v` is no boat, cart or mob.
    pub(in crate::game) fn mob_dismount_point(
        &self,
        v: u32,
        rider: u32,
    ) -> Option<horizon_core::geometry::Vec3> {
        self.mob_dismount_setdown(v, rider).map(|(at, _)| at)
    }

    /// The same setdown with the pose the rider takes there (`setPose`):
    /// each vehicle's own search — a boat's, a cart's, a mob vehicle's
    /// (a strider's lava-avoiding search, a horse's sides, an animal's
    /// blocks, else on top) — standing only for a mob.
    pub(in crate::game) fn mob_dismount_setdown(
        &self,
        v: u32,
        rider: u32,
    ) -> Option<(horizon_core::geometry::Vec3, Option<crate::pose::Pose>)> {
        let mob = self.mob_object(rider)?;
        if let Some(vehicle) = self.mob_object(v).filter(|vehicle| vehicle.removed) {
            return Some((
                self.removed_vehicle_dismount_point(
                    mob.position,
                    f64::from(mob.width()),
                    f64::from(mob.height()),
                    vehicle.position.y,
                ),
                None,
            ));
        }
        let removed_y = self
            .persist
            .removed_vehicles
            .get(&v)
            .map(|vehicle| vehicle.position().y)
            .or_else(|| {
                self.persist
                    .removals
                    .iter()
                    .chain(self.persist.destroying_vehicles.iter())
                    .find_map(|target| match *target {
                        Target::Boat(id) if id == v => {
                            self.boats.iter().find(|b| b.id == v).map(|b| b.position.y)
                        }
                        Target::Cart(id) if id == v => {
                            self.carts.iter().find(|c| c.id == v).map(|c| c.position.y)
                        }
                        _ => None,
                    })
            });
        if let Some(y) = removed_y {
            return Some((
                self.removed_vehicle_dismount_point(
                    mob.position,
                    f64::from(mob.width()),
                    f64::from(mob.height()),
                    y,
                ),
                None,
            ));
        }
        if let Some(b) = self.boat_object(v) {
            return Some(self.boat_mob_dismount_full(b, mob));
        }
        if let Some(cart) = self.cart_object(v) {
            return self.cart_dismount_point_from(cart, mob);
        }
        let vehicle = self.mob_object(v)?;
        Some(self.mount_mob_dismount(vehicle, mob))
    }

    // ---- /spreadplayers -----------------------------------------------------------------------

    pub(super) fn cmd_spreadplayers(&mut self, ctx: &Context) -> R<i32> {
        let centre = self
            .position_arg(ctx, "center")
            .unwrap_or_else(|| self.source_position());
        let float = |name: &str| match ctx.get(name) {
            Some(Arg::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        let (spread, range) = (float("spreadDistance"), float("maxRange"));
        let respect = matches!(ctx.get("respectTeams"), Some(Arg::Bool(true)));
        let max_y = match ctx.get("maxHeight") {
            Some(Arg::Int(h)) => *h,
            _ => self.world.shape.max_y(),
        };
        let min_y = self.world.shape.min_y;
        if max_y < min_y {
            return Err(err(
                "commands.spreadplayers.failed.invalid.height",
                &[&max_y, &min_y],
            ));
        }
        let targets = super::without_knots(self.entities(ctx, "targets", false)?)?;
        if targets.is_empty() {
            return Err(err("argument.entity.notfound.entity", &[]));
        }
        // SpreadPlayersCommand.getNumberOfTeams and setPlayerPositions: one
        // position per entity, or per team with respectTeams. Every `Player`
        // (the one in place and a server's other players alike) is keyed by
        // `getTeam()`; a non-player and a team-less player share one.
        let team_of = |g: &mut Self, t: Target| -> Option<String> {
            if !matches!(t, Target::Player | Target::Guest(_)) {
                return None;
            }
            g.holder_name(t)
                .and_then(|h| g.score.board.players_team(&h).map(|x| x.name.clone()))
        };
        let count = if respect {
            let mut seen: Vec<Option<String>> = Vec::new();
            for &t in &targets {
                let team = team_of(self, t);
                if !seen.contains(&team) {
                    seen.push(team);
                }
            }
            seen.len()
        } else {
            targets.len()
        };
        let centre_f = [centre[0] as f32, centre[2] as f32];
        let (cx, cz) = (f64::from(centre_f[0]), f64::from(centre_f[1]));
        let (min_x, max_x) = (cx - range, cx + range);
        let (min_z, max_z) = (cz - range, cz + range);
        // Mth.nextDouble.
        let next = |g: &mut Self, lo: f64, hi: f64| {
            if lo >= hi {
                lo
            } else {
                g.world.random.next_double() * (hi - lo) + lo
            }
        };
        let mut points: Vec<[f64; 2]> = Vec::with_capacity(count);
        for _ in 0..count {
            let x = next(self, min_x, max_x);
            let z = next(self, min_z, max_z);
            points.push([x, z]);
        }
        let mut collisions = true;
        let mut min_distance = f64::from(f32::MAX);
        let mut iteration = 0;
        while iteration < 10_000 && collisions {
            collisions = false;
            min_distance = f64::from(f32::MAX);
            for i in 0..points.len() {
                let mut neighbours = 0;
                let mut avg = [0.0f64, 0.0f64];
                for j in 0..points.len() {
                    if i == j {
                        continue;
                    }
                    let (dx, dz) = (points[i][0] - points[j][0], points[i][1] - points[j][1]);
                    let dist = (dx * dx + dz * dz).sqrt();
                    min_distance = min_distance.min(dist);
                    if dist < spread {
                        neighbours += 1;
                        avg[0] += points[j][0] - points[i][0];
                        avg[1] += points[j][1] - points[i][1];
                    }
                }
                if neighbours > 0 {
                    avg[0] /= f64::from(neighbours);
                    avg[1] /= f64::from(neighbours);
                    let length = (avg[0] * avg[0] + avg[1] * avg[1]).sqrt();
                    if length > 0.0 {
                        points[i][0] -= avg[0] / length;
                        points[i][1] -= avg[1] / length;
                    } else {
                        points[i][0] = next(self, min_x, max_x);
                        points[i][1] = next(self, min_z, max_z);
                    }
                    collisions = true;
                }
                let p = &mut points[i];
                let before = *p;
                p[0] = if p[0] < min_x {
                    min_x
                } else if p[0] > max_x {
                    max_x
                } else {
                    p[0]
                };
                p[1] = if p[1] < min_z {
                    min_z
                } else if p[1] > max_z {
                    max_z
                } else {
                    p[1]
                };
                if before != *p {
                    collisions = true;
                }
            }
            if !collisions {
                for i in 0..points.len() {
                    if !self.spread_safe(points[i], max_y) {
                        points[i][0] = next(self, min_x, max_x);
                        points[i][1] = next(self, min_z, max_z);
                        collisions = true;
                    }
                }
            }
            iteration += 1;
        }
        if min_distance == f64::from(f32::MAX) {
            min_distance = 0.0;
        }
        let float = |v: f32| Text::literal(horizon_core::java_number::float_to_string(v));
        if iteration >= 10_000 {
            let key = if respect {
                "commands.spreadplayers.failed.teams"
            } else {
                "commands.spreadplayers.failed.entities"
            };
            return Err(text_error(
                key,
                &[
                    num(points.len()),
                    float(centre_f[0]),
                    float(centre_f[1]),
                    Text::literal(super::percent_f(min_distance, 2)),
                ],
            ));
        }
        // setPlayerPositions.
        let mut total = 0.0;
        let mut index = 0;
        let mut team_points: Vec<(Option<String>, usize)> = Vec::new();
        for &t in &targets {
            let i = if respect {
                let team = team_of(self, t);
                match team_points.iter().find(|(k, _)| *k == team) {
                    Some((_, i)) => *i,
                    None => {
                        team_points.push((team, index));
                        index += 1;
                        index - 1
                    }
                }
            } else {
                index += 1;
                index - 1
            };
            let p = points[i];
            let y = self
                .spread_spawn_y(p, max_y)
                .unwrap_or_else(|| max_y.saturating_add(1));
            let mut to = [p[0].floor() + 0.5, f64::from(y), p[1].floor() + 0.5];
            let mut skip = false;
            if mod_api::__private::listened(mod_api::HookId::SpreadPlayersTeleport)
                && let (Some(entity), Some(from)) =
                    (self.network_entity_id(t), self.target_position(t))
            {
                let mut moved = to;
                let uuid = match t {
                    Target::Player => self.lan_acting_uuid,
                    Target::Guest(conn) => self.command_guest(conn).map(|g| g.uuid),
                    _ => None,
                };
                self.native_spread_players_teleport(
                    self.dim.id(),
                    entity as u32,
                    uuid,
                    from,
                    &mut moved,
                    &mut skip,
                );
                if moved.iter().all(|v| v.is_finite()) {
                    to = moved;
                }
            }
            if !skip
                && !self.teleport_across(
                    t,
                    self.source_level(),
                    to,
                    None,
                    false,
                    TeleportMotion::Stop,
                )?
            {
                // SpreadPlayersCommand passes resetCamera=true.
                self.teleport_to(t, to, None, false, true);
                self.teleport_stops(t);
            }
            let closest = points
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, q)| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt())
                .fold(f64::MAX, f64::min);
            total += closest;
        }
        let average = if targets.len() < 2 {
            0.0
        } else {
            total / targets.len() as f64
        };
        let key = if respect {
            "commands.spreadplayers.success.teams"
        } else {
            "commands.spreadplayers.success.entities"
        };
        self.feedback(Text::translate(
            key,
            &[
                num(points.len()),
                float(centre_f[0]),
                float(centre_f[1]),
                Text::literal(super::percent_f(average, 2)),
            ],
        ));
        Ok(points.len() as i32)
    }
    /// `SpreadPlayersCommand.Position.getSpawnY`.
    /// Vanilla's `Level.getBlockState` loads the candidate column during this scan.
    fn spread_spawn_y(&mut self, p: [f64; 2], max_y: i32) -> Option<i32> {
        let (x, z) = (p[0].floor() as i32, p[1].floor() as i32);
        let chunk = (x >> 4, z >> 4);
        if !horizon_client::streaming::chunk_pos_is_valid(chunk.0, chunk.1) {
            return None;
        }
        if !self.streaming.load_full_chunk(&mut self.world, chunk) {
            return None;
        }
        let air = |y: i32| {
            if !self.world.shape.contains_y(y) {
                return true;
            }
            let name: &str = &self.res.facts().get(self.world.block(x, y, z)).name;
            matches!(
                name,
                "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
            )
        };
        let mut y = max_y.min(self.world.shape.max_y()) + 1;
        let mut air2 = air(y);
        y -= 1;
        let mut air1 = air(y);
        while y > self.world.shape.min_y {
            y -= 1;
            let current = air(y);
            if !current && air1 && air2 {
                return Some(y + 1);
            }
            air2 = air1;
            air1 = current;
        }
        None
    }
    /// `SpreadPlayersCommand.Position.isSafe`.
    fn spread_safe(&mut self, p: [f64; 2], max_y: i32) -> bool {
        let Some(spawn_y) = self.spread_spawn_y(p, max_y) else {
            return false;
        };
        let y = spawn_y - 1;
        let (x, z) = (p[0].floor() as i32, p[1].floor() as i32);
        let name = self.res.facts().get(self.world.block(x, y, z)).name.clone();
        let teleportable = self
            .res
            .items()
            .block_tags
            .get("entities_can_teleport_to")
            .or_else(|| {
                self.res
                    .items()
                    .block_tags
                    .get("minecraft:entities_can_teleport_to")
            })
            .is_some_and(|set| {
                set.contains(&*name) || set.contains(name.trim_start_matches("minecraft:"))
            });
        spread_position_safe(&name, y, max_y, teleportable)
    }
}

/// `SpreadPlayersCommand.Position.isSafe`'s ground test: the spawn is below
/// `max_y`, the ground is not `liquid()` (water, lava and the bubble column,
/// `spawn_rules::liquid_block`), and it is in `entities_can_teleport_to`.
/// A data pack may add a liquid to that tag; vanilla still rejects it.
fn spread_position_safe(ground: &str, y: i32, max_y: i32, teleportable: bool) -> bool {
    y < max_y && !spawn_rules::liquid_block(ground) && teleportable
}

/// A `CommandError` whose message is a translation with component arguments.
fn text_error(key: &str, args: &[Text]) -> horizon_client::command::CommandError {
    horizon_client::command::CommandError::new(Text::translate(key, args))
}

/// `Entity.lookAt`: yaw and pitch from `from` towards `to`, the yaw wrapped
/// to -180..180 as `Mth.wrapDegrees` does.
pub(super) fn look_at(from: [f64; 3], to: [f64; 3]) -> [f32; 2] {
    let (dx, dy, dz) = (to[0] - from[0], to[1] - from[1], to[2] - from[2]);
    let horizontal = (dx * dx + dz * dz).sqrt();
    // `Entity.lookAt`: `Mth.atan2` times the folded `Mth.RAD_TO_DEG`, cast
    // to float, then `Mth.wrapDegrees`, as `CommandSourceStack.facing` does.
    let pitch = wrap_degrees(-trig::atan2_degrees(dy, horizontal));
    let yaw = wrap_degrees(trig::atan2_degrees(dz, dx) - 90.0);
    [yaw, pitch]
}

#[path = "attribute_gear.rs"]
mod attribute_gear;

/// `AttributeModifier.Operation` by its name in `/attribute … modifier add`.
fn operation_named(op: &str) -> horizon_world::attributes::Operation {
    use horizon_world::attributes::Operation;
    match op {
        "add_multiplied_base" => Operation::AddMultipliedBase,
        "add_multiplied_total" => Operation::AddMultipliedTotal,
        _ => Operation::AddValue,
    }
}

/// The operation `/attribute … modifier add` names last.
fn command_operation(ctx: &Context) -> horizon_world::attributes::Operation {
    operation_named(ctx.literals.last().map_or("add_value", String::as_str))
}

#[cfg(test)]
#[path = "attribute_missing_tests.rs"]
mod attribute_missing_tests;

#[cfg(test)]
#[path = "stand_effect_tests.rs"]
mod stand_effect_tests;

#[cfg(test)]
#[path = "swing_command_tests.rs"]
mod swing_command_tests;

#[cfg(test)]
#[path = "serverpack_command_tests.rs"]
mod serverpack_command_tests;

#[cfg(test)]
#[path = "spawn_armor_trims_command_tests.rs"]
mod spawn_armor_trims_command_tests;

#[cfg(test)]
mod allay_owner_damage_tests {
    use crate::game::native_entity_refs::tests::with_game_at;
    use horizon_client::mobs::{Damage, Mob};
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn allay_owner_adapters_compare_the_actual_player_uuid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("entity-types.json").exists() {
            eprintln!("Prepared resources unavailable; Allay Game damage coverage did not run");
            return;
        }
        with_game_at(root, |game| {
            game.build_registries();
            let actual = [101, 102, 103, 104];
            let other = [10, 20, 30, 40];
            game.level.player_uuid = Some(actual);
            game.lan_acting_uuid = Some(horizon_client::lan::playerdata::ints_uuid(actual));
            assert_eq!(game.owner_damage_uuid(), Some(actual));
            game.lan_acting_uuid = Some(horizon_client::lan::playerdata::ints_uuid(other));
            assert_eq!(
                game.owner_damage_uuid(),
                None,
                "a guest is not the owner route"
            );
            game.lan_acting_uuid = None;
            game.level.player_uuid = None;
            assert_eq!(
                game.owner_damage_uuid(),
                None,
                "no invented UUID for an unknown source"
            );
            game.level.player_uuid = Some(actual);
            game.lan_acting_uuid = Some(horizon_client::lan::playerdata::ints_uuid(actual));
            let kind = game.res.mob_types().get("minecraft:allay").unwrap().clone();
            let before = game.world.game_time;
            for melee in [true, false] {
                for liked in [Some(actual), None, Some(other)] {
                    game.mobs.clear();
                    let mut mob = Mob::new(1, kind.clone(), Vec3::new(22.5, 101.0, 22.5), 0.0);
                    mob.no_ai = true;
                    mob.extra.tame = liked.is_some();
                    mob.extra.owner = liked;
                    assert_eq!((mob.health, mob.hurt_time), (20.0, 0));
                    game.mobs.push(mob);
                    let source = Damage::player([20.5, 102.0, 20.5]);
                    let accepted = if melee {
                        game.hurt_by_player(0, 2.0, source)
                    } else {
                        // The command entry point lends its resolved attacker to the damage path.
                        let attack = game.attack_of_who(source.attacker);
                        game.with_attack(attack, |g| g.command_damage_mob(1, 2.0, source))
                    };
                    let expected = liked != Some(actual);
                    assert_eq!(accepted, expected, "melee={melee}, liked={liked:?}");
                    assert_eq!(game.mobs[0].health, if expected { 18.0 } else { 20.0 });
                    assert_eq!(game.mobs[0].extra.owner, liked);
                    assert_eq!(game.world.game_time, before);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{look_at, spread_position_safe, take_new_reinforcements};
    use horizon_client::mobs::{MobEvent, Who};
    use horizon_gameplay::commands::sound::playsound_placement;

    #[test]
    fn command_reinforcements_leave_prior_requests_and_other_events_queued() {
        let request = |mob| MobEvent::Reinforcements {
            mob,
            target: Who::Player,
        };
        let mut events = vec![request(1), MobEvent::Sound("before", [0.; 3], 1., 1.)];
        let queued = events.len();
        events.extend([
            request(2),
            MobEvent::Sound("after", [0.; 3], 1., 1.),
            request(3),
        ]);
        assert_eq!(
            take_new_reinforcements(&mut events, queued),
            [(2, Who::Player), (3, Who::Player)]
        );
        assert!(matches!(
            events.as_slice(),
            [
                MobEvent::Reinforcements { mob: 1, .. },
                MobEvent::Sound("before", ..),
                MobEvent::Sound("after", ..)
            ]
        ));
        assert!(take_new_reinforcements(&mut events, queued).is_empty());
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn command_reinforcements_tolerate_a_damage_handler_clearing_its_outbox() {
        let mut events = vec![MobEvent::Sound("after", [0.; 3], 1., 1.)];
        assert!(take_new_reinforcements(&mut events, 4).is_empty());
        assert_eq!(events.len(), 1);
    }

    fn assert_angle(got: f32, want: f32) {
        assert!((got - want).abs() < 1.0e-4, "{got} is not {want}");
    }

    /// `SpreadPlayersCommand.Position.isSafe` is `y < maxHeight && !liquid() &&
    /// in entities_can_teleport_to`: even with a liquid in that tag (a data pack
    /// can put one there; the shipped tag holds none of the three), water, lava
    /// and a bubble column are unsafe ground, and a solid in the tag is safe.
    #[test]
    fn a_liquid_ground_is_unsafe_for_spreadplayers_even_in_the_teleport_tag() {
        assert!(!spread_position_safe("minecraft:water", 63, 64, true));
        assert!(!spread_position_safe("minecraft:lava", 63, 64, true));
        assert!(!spread_position_safe(
            "minecraft:bubble_column",
            63,
            64,
            true
        ));
        assert!(spread_position_safe("minecraft:stone", 63, 64, true));
        assert!(!spread_position_safe("minecraft:stone", 63, 64, false));
        assert!(!spread_position_safe("minecraft:stone", 64, 64, true));
    }

    /// `Entity.lookAt` wraps the yaw with `Mth.wrapDegrees`, so a target to
    /// the north-west turns the entity to 135 degrees, not to -225, and a
    /// target due north leaves -180 rather than 180.
    #[test]
    fn a_facing_target_wraps_the_yaw_to_180() {
        let at = [0.0, 64.0, 0.0];
        assert_angle(look_at(at, [-1.0, 64.0, -1.0])[0], 135.0);
        assert_angle(look_at(at, [0.0, 64.0, -1.0])[0], -180.0);
        assert_angle(look_at(at, [1.0, 64.0, 0.0])[0], -90.0);
        assert_angle(look_at(at, [0.0, 64.0, 1.0])[0], 0.0);
        assert_angle(look_at(at, [-1.0, 64.0, 0.0])[0], 90.0);
        // The pitch is the elevation, unchanged; its own wrap is a no-op.
        assert_angle(look_at(at, [0.0, 65.0, 1.0])[1], -45.0);
    }

    /// `PlaySoundCommand.playSound`: inside the range the point and volume are
    /// the command's own, exactly on it still is, past it there is nothing
    /// without a minimum volume, and with one the point is two blocks from the
    /// target towards the sound and the volume is that minimum.
    #[test]
    fn a_target_past_the_range_hears_it_two_blocks_away() {
        let pos = [0.0, 64.0, 0.0];
        let near = [0.0, 64.0, 15.0];
        assert_eq!(
            playsound_placement(pos, near, 16.0, 3.0, 0.0),
            Some((pos, 3.0))
        );
        let on_the_edge = [16.0, 64.0, 0.0];
        assert_eq!(
            playsound_placement(pos, on_the_edge, 16.0, 3.0, 0.0),
            Some((pos, 3.0))
        );
        let far = [0.0, 64.0, 32.0];
        assert_eq!(playsound_placement(pos, far, 16.0, 3.0, 0.0), None);
        assert_eq!(
            playsound_placement(pos, far, 16.0, 3.0, 0.5),
            Some(([0.0, 64.0, 30.0], 0.5))
        );
    }

    /// The range is squared as a float, as `Mth.square(getRange(volume))` is:
    /// a point between that square and the double one is past the range in
    /// vanilla, so it gets the `minVolume` placement rather than full volume.
    #[test]
    fn the_range_square_rounds_as_a_float() {
        let volume = 1.1f32;
        let range = 16.0 * volume;
        let float_square = f64::from(range * range);
        let double_square = f64::from(range) * f64::from(range);
        assert!(float_square < double_square);
        let dist2 = (float_square + double_square) / 2.0;
        let pos = [0.0, 64.0, 0.0];
        let target = [dist2.sqrt(), 64.0, 0.0];
        assert_eq!(
            playsound_placement(pos, target, range, volume, 0.0),
            None,
            "past the float range"
        );
        let moved = playsound_placement(pos, target, range, volume, 0.7);
        let Some((point, heard)) = moved else {
            panic!("minVolume should place it");
        };
        assert_eq!(heard, 0.7);
        assert!((point[0] - (target[0] - 2.0)).abs() < 1e-9, "{point:?}");
        assert_eq!(point[1..], [64.0, 0.0]);
    }
}

#[cfg(test)]
mod vehicle_damage_command_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;
    /// A server game with commands allowed and chunk 0 0 force-loaded.
    pub(super) fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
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
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
                .join(format!("h050-{:?}", std::thread::current().id())),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);

        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        test(&mut game);
    }

    #[test]
    #[ignore = "daily"]
    fn generic_commands_reach_actual_vehicle_damage_and_drop() {
        with_game(|game| {
            game.creative = true; // issuer creative is not an attacker
            let clock = game.world.game_time;
            for (kind, n) in [("oak_boat", 1), ("minecart", 2)] {
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(&format!(
                    "summon {kind} 4.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
                )));
                let id = game
                    .boats
                    .iter()
                    .map(|b| b.id)
                    .chain(game.carts.iter().map(|c| c.id))
                    .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                    .unwrap();
                assert!(
                    game.run_command(&format!("damage {uuid} 1 minecraft:generic")),
                    "accepted small hit must reach vehicle"
                );
                let damage = if kind == "oak_boat" {
                    game.boats.iter().find(|b| b.id == id).unwrap().damage
                } else {
                    game.carts.iter().find(|c| c.id == id).unwrap().damage
                };
                assert_eq!(damage, 10.0);
                assert!(game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
                assert!(!game.boats.iter().any(|b| b.id == id));
                assert!(!game.carts.iter().any(|c| c.id == id));
                assert_eq!(
                    game.dropped
                        .iter()
                        .filter(|d| d.stack.item.as_ref() == format!("minecraft:{kind}")
                            && d.stack.count == 1)
                        .count(),
                    1
                );
                let n = n + 2;
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(&format!(
                    "summon {kind} 8.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b}}"
                )));
                let id = game
                    .boats
                    .iter()
                    .map(|b| b.id)
                    .chain(game.carts.iter().map(|c| c.id))
                    .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                    .unwrap();
                assert!(game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
                let damage = if kind == "oak_boat" {
                    game.boats.iter().find(|b| b.id == id).unwrap().damage
                } else {
                    game.carts.iter().find(|c| c.id == id).unwrap().damage
                };
                assert_eq!(damage, 40.0, "exact threshold survives");
            }
            // Fresh rejected subjects avoid relying on vehicle data adoption.
            for (kind, n) in [("oak_boat", 5), ("minecart", 6)] {
                let uuid = format!("000001f4-0000-0000-0000-{n:012x}");
                assert!(game.run_command(&format!("summon {kind} 11.5 200 5.5 {{UUID:[I;500,0,0,{n}],NoGravity:1b,Invulnerable:1b}}")));
                let id = game
                    .boats
                    .iter()
                    .map(|b| b.id)
                    .chain(game.carts.iter().map(|c| c.id))
                    .find(|id| game.persist.uuid_of(*id) == Some([500, 0, 0, n]))
                    .unwrap();
                assert!(!game.run_command(&format!("damage {uuid} 4 minecraft:generic")));
                let damage = if kind == "oak_boat" {
                    game.boats.iter().find(|b| b.id == id).unwrap().damage
                } else {
                    game.carts.iter().find(|c| c.id == id).unwrap().damage
                };
                assert_eq!(damage, 0.0);
            }
            assert_eq!(game.world.game_time, clock);
        });
    }
    fn attribute_guests(
        game: &mut Game<'_>,
    ) -> Vec<std::sync::mpsc::Receiver<horizon_client::lan::Out>> {
        use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::{atomic::AtomicI32, mpsc};
        game.world_root = game.options.game_dir.as_ref().unwrap().join("h082-world");
        std::fs::create_dir_all(&game.world_root).unwrap();
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: true,
                force_game_mode: false,
            },
            NetConfig {
                announce: false,
                ..NetConfig::loopback(0, "attribute-test".into(), 2)
            },
            HubConfig {
                default_game_mode: 1,
                guest_commands: true,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 3,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let mut receivers = Vec::new();
        for (conn, name, position) in [
            (2, "Bob", [7.5, 100.0, 4.5]),
            (3, "Carol", [10.5, 100.0, 4.5]),
        ] {
            let (tx, rx) = mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid: horizon_protocol::crypto::offline_uuid(name),
                    name: name.into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(2),
                    brand: "test".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                conn as i32,
                position,
                2,
            );
            guest.dimension = "minecraft:overworld".into();
            guest.placed = true;
            guest.loaded = true;
            guest.game_mode = 1;
            game.lan.as_mut().unwrap().hub.guests.push(guest);
            receivers.push(rx);
        }
        let host = game.lan.as_mut().unwrap();
        for name in ["Bob", "Carol"] {
            host.hub
                .ops
                .insert(horizon_protocol::crypto::offline_uuid(name), 2);
        }
        host.hub.refresh_permissions();
        assert!(host.hub.guests.iter().all(|guest| guest.permission == 2));
        receivers
    }
    fn attribute_chat_count(rx: &std::sync::mpsc::Receiver<horizon_client::lan::Out>) -> usize {
        use horizon_client::lan::Out;
        use horizon_protocol::packets::play::Clientbound;
        let mut bodies = Vec::new();
        for out in rx.try_iter() {
            match out {
                Out::Packet(body) => bodies.push(body),
                Out::Packets(more) => bodies.extend(more),
                Out::Disconnect(_) => panic!("actual registered guest disconnected"),
            }
        }
        bodies
            .iter()
            .filter(|body| {
                let mut r = horizon_protocol::buf::Reader::new(body);
                let id = r.varint().unwrap();
                matches!(
                    Clientbound::decode(id, r.rest()).unwrap(),
                    Clientbound::SystemChat(_)
                )
            })
            .count()
    }
    #[test]
    #[ignore = "daily"]
    fn direct_guest_attributes_adopt_the_target_and_restore_the_issuer() {
        use crate::game::commands::Target;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 100.0, 4.5)).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 1, 99);
            game.creative = true;
            assert!(game.run_command("fill 0 99 0 15 99 15 stone"));
            assert!(game.run_command("attribute @s minecraft:armor base set 2"));
            let host_uuid = game.acting_uuid();
            let clock = game.world.game_time;
            let dimension = game.dim;
            let receivers = attribute_guests(game);
            for (conn, name) in [(2, "Bob"), (3, "Carol")] {
                let g = game.command_guest(conn).unwrap();
                assert_eq!(g.uuid, horizon_protocol::crypto::offline_uuid(name));
                assert_eq!(g.health, 20.0);
                assert!(g.loaded && g.placed);
                assert_eq!(g.game_mode, 1);
                assert_eq!(
                    game.for_player(Target::Guest(conn), |g| g
                        .player
                        .as_mut()
                        .unwrap()
                        .attribute("minecraft:armor")
                        .unwrap()),
                    Some(0.0)
                );
            }
            // Existing guest-issued Player path is positive before direct Guest dispatch.
            assert_eq!(
                game.for_player(Target::Guest(2), |g| g
                    .run_command("attribute @s minecraft:armor base set 3")),
                Some(true)
            );
            assert_eq!(
                game.for_player(Target::Guest(2), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()),
                Some(3.0)
            );
            for rx in &receivers {
                attribute_chat_count(rx);
            }
            game.chat_capture = Some(Vec::new());
            let accepted = game.run_command("attribute Bob minecraft:armor base set 4");
            let issuer = game.chat_capture.take().unwrap();
            // This assertion fails old on the actual guest model, not feedback alone.
            assert_eq!(
                game.for_player(Target::Guest(2), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()),
                Some(4.0)
            );
            assert!(accepted);
            assert_eq!(issuer.len(), 1);
            assert!(issuer[0].plain().contains("Bob"));
            assert_eq!(
                attribute_chat_count(&receivers[0]),
                0,
                "success belongs to issuer, not Bob"
            );
            assert_eq!(
                game.player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap(),
                2.0
            );
            assert_eq!(
                game.for_player(Target::Guest(3), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()),
                Some(0.0)
            );
            assert_eq!(
                game.for_player(Target::Guest(2), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:max_health")
                    .unwrap()),
                Some(20.0)
            );
            game.chat_capture = Some(Vec::new());
            assert!(
                !game.run_command("attribute Bob minecraft:armor modifier remove h082:missing")
            );
            let errors = game.chat_capture.take().unwrap();
            assert_eq!(errors.len(), 1);
            assert!(errors[0].plain().contains("h082:missing"));
            assert_eq!(
                attribute_chat_count(&receivers[0]),
                0,
                "error returns to issuer"
            );
            game.chat_capture = Some(Vec::new());
            assert!(game.run_command("attribute Bob minecraft:armor base reset"));
            assert_eq!(game.chat_capture.take().unwrap().len(), 1);
            assert_eq!(
                game.for_player(Target::Guest(2), |g| g
                    .player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:armor")
                    .unwrap()),
                Some(0.0)
            );
            assert_eq!(game.acting_uuid(), host_uuid);
            assert_eq!(game.lan_acting, None);
            assert_eq!(game.dim, dimension);
            assert_eq!(game.world.game_time, clock);
            assert_eq!(game.player.as_ref().unwrap().health.health(), 20.0);
        });
    }
    #[test]
    #[ignore = "daily"]
    fn existing_attribute_operations_keep_their_exact_success_messages() {
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(4.5, 200.0, 4.5)).unwrap());
            crate::game::native_entity_refs::tests::bind_local_player(game, 1, 99);
            assert!(
                game.run_command("summon pig 6.5 200 4.5 {UUID:[I;82,0,0,1],NoAI:1b,NoGravity:1b}")
            );
            assert!(
                game.run_command("summon armor_stand 8.5 200 4.5 {UUID:[I;82,0,0,2],NoGravity:1b}")
            );
            for target in [
                "@s",
                "00000052-0000-0000-0000-000000000001",
                "00000052-0000-0000-0000-000000000002",
            ] {
                for operation in [
                    "get",
                    "base get",
                    "base set 2",
                    "base get",
                    "base reset",
                    "modifier add h082:reply 1 add_value",
                    "modifier value get h082:reply",
                    "get",
                    "modifier remove h082:reply",
                ] {
                    let command = format!("attribute {target} minecraft:armor {operation}");
                    game.chat_capture = Some(Vec::new());
                    game.cmds.results = Some(Vec::new());
                    assert!(game.run_command(&command), "{command}");
                    let messages = game.chat_capture.take().unwrap();
                    assert_eq!(messages.len(), 1, "{command}");
                    let components: Vec<_> = messages.iter().map(|m| m.component()).collect();
                    println!(
                        "H082_EXISTING {}",
                        serde_json::json!({"command":command,"messages":components,"results":game.cmds.results.take().unwrap()})
                    );
                }
            }
        });
    }
}

impl Game<'_> {
    /// `PoiTypes`: the point of interest type of a block state.
    pub(in crate::game) fn poi_type(
        &self,
        state: horizon_world::registry::BlockStateId,
    ) -> Option<&str> {
        let table = &self.stations().professions;
        let state = self.pack.assets.registry.state(state)?;
        table.pois.name(table.pois.classify(state)?)
    }
}

#[cfg(test)]
#[path = "particle_command_tests.rs"]
mod particle_command_tests;

#[cfg(test)]
#[path = "attribute_tests.rs"]
mod attribute_tests;

#[cfg(test)]
mod attribute_modifier_command_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::chunk::Chunk;
    use horizon_client::motion::PlayerMotion;
    use horizon_client_core::nbt_value::text;
    use horizon_core::geometry::Vec3;
    use horizon_core::nbt::Tag;
    use horizon_core::position::ChunkPos;
    use std::sync::Arc;

    fn with_game(test: impl FnOnce(&mut Game<'_>)) {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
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
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir = Some(
            std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap()).join(format!(
                "attribute-modifier-{:?}",
                std::thread::current().id()
            )),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.build_registries();
        game.set_allow_commands(true);
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command("forceload add 0 0"));
        test(&mut game);
    }

    /// `AttributeCommand.addModifier` uses `AttributeInstance.addPermanentModifier`;
    /// `AttributeInstance.pack` saves only permanent modifiers. A command
    /// modifier must therefore be in the player's saved list and survive a reload.
    #[test]
    #[ignore = "daily"]
    fn a_command_modifier_is_saved_with_the_player() {
        with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.reset_entity_residency();
            game.native_lifecycle
                .begin_open(mod_api::Authority::IntegratedServer);
            crate::game::native_entity_refs::tests::bind_local_player(game, 1, 1);
            assert!(game.run_command(
                "attribute @s minecraft:step_height modifier add test:a 0.4 add_value"
            ));
            assert_eq!(
                game.player
                    .as_mut()
                    .unwrap()
                    .attribute("minecraft:step_height")
                    .unwrap(),
                1.0
            );
            let saved = game.player.as_ref().unwrap().saved_attributes();
            let holds = match &saved {
                Tag::List(instances) => instances.iter().any(|entry| {
                    text(entry.get("id")).as_deref() == Some("minecraft:step_height")
                        && matches!(
                            entry.get("modifiers"),
                            Some(Tag::List(modifiers))
                                if modifiers
                                    .iter()
                                    .any(|m| text(m.get("id")).as_deref() == Some("test:a"))
                        )
                }),
                _ => false,
            };
            assert!(holds, "saved attributes: {saved:?}");
            let mut back = PlayerMotion::new(game.motion, Vec3::ZERO).unwrap();
            back.apply_saved_attributes(Some(&saved)).unwrap();
            assert_eq!(
                back.attribute("minecraft:step_height").unwrap(),
                1.0,
                "saved attributes: {saved:?}"
            );
        });
    }
}

#[cfg(test)]
#[path = "attribute_equipment_tests.rs"]
mod attribute_equipment_tests;

#[cfg(test)]
#[path = "guest_vehicle_relation_tests.rs"]
mod guest_vehicle_relation_tests;
