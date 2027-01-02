//! Tridents: `TridentItem.releaseUsing` (throw after 10 ticks, or Riptide in
//! water or rain) and `ThrownTrident` (arrow flight with 0.99 water inertia,
//! 8 damage plus Impaling, the reversed bounce off a hit, sticking, Loyalty's
//! return to the owner, pickup) with `ThrownTridentRenderer`, and Channeling's
//! lightning on a hit (`channeling.json`).
use super::level_sounds::LevelSound;
use super::{Game, commands::Target, creatures::ProjectileHitter, minecarts::CartHit};
use horizon_client::{
    arrows::{BlockReaction, Pickup, back_off, clip_block_hit},
    enchant::EffectContext,
    items::ItemStack,
    lan::guest::Guest,
    mesher::Vertex,
    mobs::{Damage, DamageKind, Species, Who, anim::Poses},
    projectiles::{Projectile, ProjectileKind, border_stop},
};
use horizon_core::{
    geometry::{Aabb, Vec3},
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use mod_api::SoundSource;

pub(super) use horizon_gameplay::trident::ThrownTrident;
use horizon_gameplay::trident::{
    HALF, border_bounce, breeze_deflect, loyalty_from_item_at, segment_box,
};

/// A player a trident can return to (its owner) or that can pick it up: this
/// game's own, or a server's guest.
#[derive(Clone, Copy)]
struct Catcher {
    /// The guest's connection; `None` for this game's player.
    guest: Option<u32>,
    /// The guest's entity id (unused for this game's player).
    id: i32,
    feet: Vec3,
    eye: Vec3,
    /// `Player.aiStep` touches things only while alive and not a spectator.
    touches: bool,
    creative: bool,
    uuid: Option<[i32; 4]>,
}
/// `Abilities.instabuild` of the player a trident's hit names
/// (`damageSources().trident(this, owner)`), which `VehicleEntity.hurtServer`
/// (a discard, no item), `isCreativePlayer` (a fixed frame gives way, an
/// invulnerable entity doesn't refuse) and `ItemFrame.dropItem`
/// (`hasInfiniteMaterials`: no drops) read: the mode of the guest who threw it
/// (`thrower`, found by `guest`; no player once they have left), else this
/// game's own player's (`local`). Tridents tick outside every guest's turn,
/// so `local` is never the throwing guest's.
fn thrower_creative<'g>(
    thrower: Option<u32>,
    guest: impl FnOnce(u32) -> Option<&'g Guest>,
    local: bool,
) -> bool {
    thrower.map_or(local, |conn| guest(conn).is_some_and(Guest::creative))
}

/// `EnchantmentHelper.pickHighestLevel(stack, TRIDENT_SOUND)` or
/// `SoundEvents.TRIDENT_THROW`.
fn trident_sound(
    enchantments: &horizon_client::enchant::Enchantments,
    stack: &ItemStack,
) -> String {
    enchantments
        .pick_highest_level(stack, "minecraft:trident_sound")
        .and_then(|entry| {
            entry
                .as_str()
                .or_else(|| entry["sound_id"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "minecraft:item.trident.throw".to_owned())
}
impl Game<'_> {
    /// `ItemStack.nextDamageWillBreak`: a damageable stack (max_damage and
    /// damage components, not unbreakable — a crafted unbreakable or
    /// max_damage-removed trident never breaks) one point from its
    /// (possibly overridden) maximum.
    pub(in crate::game) fn trident_next_damage_will_break(&self, stack: &ItemStack) -> bool {
        let items = self.items();
        if !horizon_client::stations::is_damageable(items, stack) {
            return false;
        }
        let max = horizon_client::stations::max_damage(items, stack);
        let damage = (stack.damage.min(i32::MAX as u32) as i32).clamp(0, max.max(0));
        damage >= max.wrapping_sub(1)
    }
    /// `EnchantmentHelper.pickHighestLevel(itemStack, TRIDENT_SOUND)` or
    /// `SoundEvents.TRIDENT_THROW`: the sound both the throw and the Riptide
    /// spin play (Riptide's own list, clamped to its third entry).
    fn trident_sound(&self, stack: &ItemStack) -> String {
        trident_sound(self.item_enchantments(), stack)
    }
    /// `EnchantmentHelper.getTridentSpinAttackStrength` over `random`: the stack's
    /// `minecraft:trident_spin_attack_strength` effects, starting at 0.
    pub(in crate::game) fn trident_spin_strength_with(
        &self,
        stack: &ItemStack,
        random: &mut EntityRandom,
    ) -> f32 {
        self.item_enchantments().modify_unfiltered_value(
            stack,
            "minecraft:trident_spin_attack_strength",
            random,
            0.0,
        )
    }
    /// Bounds of the spin strength over every random draw of the component's
    /// effects, reading no random stream. Equal for the stock effect; wider for
    /// a data pack whose effect can consume randomness.
    pub(in crate::game) fn trident_spin_strength_bounds(&self, stack: &ItemStack) -> (f32, f32) {
        self.item_enchantments().modify_unfiltered_value_bounds(
            stack,
            "minecraft:trident_spin_attack_strength",
            0.0,
        )
    }
    /// The same read for a preview: clones the player's random so a query never
    /// advances it.
    pub(in crate::game) fn trident_spin_strength(&self, stack: &ItemStack) -> f32 {
        let mut random = self.player.as_ref().map_or_else(
            || EntityRandom::own(LegacyRandom::new(0)),
            |p| p.random.clone(),
        );
        self.trident_spin_strength_with(stack, &mut random)
    }
    /// The same read on a player's live random, as `use` and `releaseUsing` draw it.
    fn trident_spin_strength_live(&mut self, stack: &ItemStack) -> f32 {
        let enchantments = self.item_enchantments().clone();
        let Some(player) = self.player.as_mut() else {
            return 0.0;
        };
        enchantments.modify_unfiltered_value(
            stack,
            "minecraft:trident_spin_attack_strength",
            &mut player.random,
            0.0,
        )
    }
    /// `TridentItem.use`: start the throw unless one more use would break it.
    /// Returns false for `InteractionResult.FAIL` (about to break, or Riptide
    /// while dry) so callers neither dip the hand nor consume the click.
    pub(super) fn use_trident(&mut self, stack: &ItemStack) -> bool {
        if &*stack.item != "minecraft:trident"
            || !self.stack_can_perform(stack, super::item_abilities::ability::TRIDENT_THROW, true)
        {
            return false;
        }
        let riptide = self.trident_spin_strength_live(stack) > 0.0;
        if self.trident_next_damage_will_break(stack) || (riptide && !self.in_water_or_rain()) {
            return false;
        }
        self.start_using_item();
        true
    }
    pub(in crate::game) fn in_water_or_rain(&mut self) -> bool {
        let Some(p) = &self.player else { return false };
        let (at, top) = (p.position, p.bounds().max_position().y);
        p.fluids.was_touching_water || self.in_rain(at, top)
    }
    /// The `summon_entity` and `play_sound` effects of `channeling.json`: in a
    /// thunderstorm (`weather_check`) a spot that sees the sky (`can_see_sky`)
    /// gets a lightning bolt and the thunder sound.
    fn channel_lightning(&mut self, at: [f64; 3], guest: Option<u32>) {
        // Level.isThundering: the thunder level, in dimensions with weather.
        if !self.can_have_weather() || self.weather_levels(1.0).1 <= 0.9 {
            return;
        }
        // BlockAndLightGetter.canSeeSky: full sky light.
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        if self.world.light(x, y, z) >> 4 != 15 {
            return;
        }
        if !self.lightning_strike_allowed(self.lan_acting_uuid, [x, y, z], "trident") {
            return;
        }
        self.spawn_bolt(at, false);
        // The summon effect's owner is the thrower: LightningBolt.setCause.
        if let Some(bolt) = self.bolts.last_mut() {
            bolt.cause = Some(guest);
        }
        self.audio
            .play("minecraft:item.trident.thunder", Some(at), 5.0, 1.0);
    }
    /// `minecraft:hit_block` of Channeling (`AbstractArrow.hitBlockEnchantmentEffects`):
    /// the block the trident hit at `at`, if it is a lightning rod, with the hit
    /// location clamped into the block (`BlockPos.clampLocationWithin`).
    fn channel_rod_hit(&mut self, block: BlockPos, at: Vec3, guest: Option<u32>) {
        let state = self.world.block(block.x, block.y, block.z);
        if !self.in_lightning_rods_tag(state) {
            return;
        }
        let edge = f64::from(1.0e-5f32);
        let clamp =
            |v: f64, origin: i32| v.clamp(f64::from(origin) + edge, f64::from(origin) + 1.0 - edge);
        self.channel_lightning(
            [
                clamp(at.x, block.x),
                clamp(at.y, block.y),
                clamp(at.z, block.z),
            ],
            guest,
        );
    }
    /// `TridentItem.releaseUsing`.
    pub(super) fn release_trident(&mut self, ticks: u32) {
        if ticks < 10 {
            return;
        }
        let Some(stack) = self.held() else {
            return;
        };
        if !self.stack_can_perform(stack, super::item_abilities::ability::TRIDENT_THROW, true) {
            return;
        }
        let stack = stack.clone();
        let Some(eye) = self.eye_position() else {
            return;
        };
        let strength = self.trident_spin_strength_live(&stack);
        let riptide = strength > 0.0;
        // `releaseUsing` checks the wet/passenger conditions, then nextDamageWillBreak again.
        if riptide && (!self.in_water_or_rain() || self.riding.is_some()) {
            return;
        }
        if self.trident_next_damage_will_break(&stack) {
            return;
        }
        // `pickHighestLevel(TRIDENT_SOUND)` or the throw sound, for either branch.
        let sound = self.trident_sound(&stack);
        let at = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        // Counted (on the server) before the throw or the spin.
        if self.remote.is_none() {
            self.award_stat("used", "minecraft:trident", 1);
        }
        if riptide {
            // `hurtWithoutBreaking` and the sound belong to the server; a server's
            // client only launches.
            let server_client = self.remote.is_some();
            if !server_client {
                self.hurt_held_without_breaking(1);
            }
            let spin_stack = self.held().cloned();
            let push = self
                .movement_trig()
                .riptide_push(self.pitch, self.yaw, strength);
            if let Some(p) = self.player.as_mut() {
                p.velocity = p.velocity.add_vector(push);
                // Player.startAutoSpinAttack(20, 8, stack).
                p.auto_spin_attack_ticks = 20;
                p.auto_spin_attack_dmg = 8.0;
                p.auto_spin_attack_item = spin_stack;
            }
            // The self move clips to the ceiling and ends ground contact
            // before the release tick chooses its friction and jump.
            if self.player.as_ref().is_some_and(|p| p.ground.on_ground) {
                let entities = self.player_entity_collisions();
                let player = self.player.as_mut().expect("grounded player");
                let before = player.position;
                let _ = horizon_client::motion::MotionWorld {
                    entities: &entities,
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
                .move_self(
                    &mut horizon_world::move_gate::MoveGate::new(),
                    Vec3::new(0.0, f64::from(1.1999999_f32), 0.0),
                );
                // `ServerPlayer.move` sends its client nothing: the client lifted
                // itself. The acting player's record moves with its body, or the
                // turn's end would send the lift back as a teleport that stops
                // the spin (#19797).
                if let Some(conn) = self.lan_acting
                    && let Some(host) = self.lan.as_mut()
                {
                    let moved = player.position.subtract(before);
                    host.hub.update_guest(conn, |g| {
                        g.position[0] += moved.x;
                        g.position[1] += moved.y;
                        g.position[2] += moved.z;
                    });
                }
            }
            if !server_client {
                // level.playSound(null, player, sound, PLAYERS, 1, 1).
                match (self.lan_acting_entity, at) {
                    (Some(player), Some(at)) => {
                        let sound =
                            LevelSound::new(&sound, at, 1.0, 1.0).in_source(SoundSource::Players);
                        self.play_bound_sound(sound, player, None);
                    }
                    _ => self.audio.play(&sound, at, 1.0, 1.0),
                }
                if let (Some(player), Some(name)) =
                    (self.lan_acting_uuid, self.lan_acting_name.clone())
                {
                    self.native_player_riptide(player, &name);
                }
            }
            return;
        }
        // The server throws the trident.
        if self.remote.is_some() {
            return;
        }
        // hurtWithoutBreaking (Unbreaking applies), then consumeAndReturn(1, player).
        self.hurt_held_without_breaking(1);
        let mut thrown = self.held().cloned().unwrap_or(stack);
        if thrown.count > 1 {
            thrown.stack_id = horizon_core::provenance::StackId::NONE;
        }
        thrown.count = 1;
        if !self.creative {
            let held = self.held_mut();
            if let Some(stack) = held {
                stack.count = stack.count.saturating_sub(1);
                if stack.count == 0 {
                    *held = None;
                }
            }
        }
        // ThrownTrident's AbstractArrow(type, owner, level, ...): getEyeY() - 0.1F.
        let start = Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]);
        let mut projectile = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::Snowball,
            start,
            Some(Who::Player),
        );
        let (v, on_ground) = self.player.as_ref().map_or((Vec3::ZERO, true), |p| {
            (self.known_player_movement(), p.ground.on_ground)
        });
        projectile.shoot_from_rotation(self.pitch, self.yaw, 0.0, 2.5, 1.0, v, on_ground);
        let id = self.take_entity_id();
        if let Some(uuid) = projectile.uuid {
            self.persist.uuids.insert(id, uuid);
        }
        let owner_uuid = self.acting_player_uuid();
        let loyalty = loyalty_from_item_at(
            &world_stations!(self).enchantments,
            &thrown,
            &self.hit_place(Some([start.x, start.y, start.z])),
            &mut self.world.random,
        );
        // ThrownTrident's AbstractArrow constructor: the thrown stack's
        // CAN_BREAK component becomes the break predicate.
        let can_break = thrown
            .data()
            .and_then(|d| d.other("minecraft:can_break"))
            .and_then(horizon_client::projectiles::can_break_predicate);
        self.tridents.push(ThrownTrident {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            loyalty,
            stack: thrown,
            position: start,
            previous: start,
            velocity: projectile.velocity,
            needs_sync: false,
            yaw: projectile.yaw,
            pitch: projectile.pitch,
            in_ground: false,
            in_ground_time: 0,
            life: 0,
            shake: 0,
            dealt_damage: false,
            critical: false,
            base_damage: 2.0,
            pierce_level: 0,
            no_physics: false,
            returning: 0,
            pickup: if self.creative {
                Pickup::CreativeOnly
            } else {
                Pickup::Allowed
            },
            left_owner: false,
            has_been_shot: false,
            can_break,
            owner_uuid: Some(owner_uuid),
            no_gravity: false,
            on_ground: false,
            support: Default::default(),
            fire_ticks: 0,
            fall_distance: 0.0,
            sound_event: horizon_client::entity_nbt::TRIDENT_HIT_GROUND.to_owned(),
            was_touching_water: false,
            was_touching_lava: false,
            age: 0,
            owner: 0,
            guest: self.lan_acting,
            random: projectile.random.0,
            deflected_by: None,
            first_tick: true,
            canceled_impact_inside: false,
            last_state: None,
            size_answer: None,
        });
        self.player_projectile_shot();
        // level.playSound(null, trident, sound, PLAYERS, 1, 1).
        let throw = LevelSound::new(&sound, [start.x, start.y, start.z], 1.0, 1.0)
            .in_source(SoundSource::Players);
        self.play_bound_sound(throw, id, None);
    }
    /// `TridentItem.asProjectile` and `Projectile.spawnProjectileUsingShoot`:
    /// a `ThrownTrident` of one of `stack` at `at` (its loyalty read from the
    /// item, `Pickup.ALLOWED`), shot along `dir` with its own random, then
    /// `setOwner` (`owner`'s UUID; an ominous item spawner's is gone by the
    /// trident's first tick, so nobody owns it then). No throw sound.
    pub(in crate::game) fn shoot_trident_item(
        &mut self,
        at: Vec3,
        dir: [f64; 3],
        stack: &ItemStack,
        power: f32,
        uncertainty: f32,
        spawner_owner: Option<[i32; 4]>,
    ) {
        // Only a whole stack takes its ID along: two stacks never share one.
        let one = Self::one_of(stack);
        let id = self.take_entity_id();
        let mut shot = horizon_client::projectiles::Projectile::new(
            horizon_client::projectiles::ProjectileKind::Trident { critical: false },
            at,
            None,
        );
        // `AbstractArrow`'s positioned constructor, before ThrownTrident's own:
        // the trident is its own `firedFromWeapon`, so its Piercing
        // (`EnchantmentHelper.getPiercingCount`, `Math.max(0, count.intValue())`)
        // becomes the pierce level when above 0, cast to a byte.
        let place = self.hit_place(None);
        let ctx = horizon_client::enchant::EffectContext {
            place: Some(&place),
            tool: Some(&one),
            items: Some(world_items!(self)),
            ..Default::default()
        };
        let pierce = world_stations!(self).enchantments.modify_value(
            Some(&one),
            "minecraft:projectile_piercing",
            &ctx,
            &mut self.world.random,
            0.0,
        );
        let pierce = (pierce as i32).max(0);
        // The constructor's `getLoyaltyFromItem` draws from the level's random.
        let loyalty = loyalty_from_item_at(
            &world_stations!(self).enchantments,
            &one,
            &self.hit_place(Some([at.x, at.y, at.z])),
            &mut self.world.random,
        );
        shot.shoot_own(dir, power, uncertainty);
        let mut t = ThrownTrident::with_random(id, at, shot.yaw, shot.pitch, shot.random.0);
        t.velocity = shot.velocity;
        t.pierce_level = pierce as i8;
        t.loyalty = loyalty;
        // ThrownTrident's AbstractArrow constructor: the stack's CAN_BREAK
        // component becomes the break predicate.
        t.can_break = one
            .data()
            .and_then(|d| d.other("minecraft:can_break"))
            .and_then(horizon_client::projectiles::can_break_predicate);
        t.stack = one;
        // TridentItem.asProjectile allows pickup, but AbstractArrow.setOwner
        // changes it to DISALLOWED for an OminousItemSpawner. A dispenser's
        // ownerless projectile keeps ALLOWED.
        t.pickup = if spawner_owner.is_some() {
            Pickup::Disallowed
        } else {
            Pickup::Allowed
        };
        if let Some(uuid) = shot.uuid {
            self.persist.uuids.insert(t.id, uuid);
        }
        t.owner_uuid = spawner_owner;
        self.tridents.push(t);
    }
    /// The thrower's `PLAYER_HURT_ENTITY` for a trident hit: run as the
    /// guest that threw it, and not at all once they have left.
    fn thrower_hit(
        &mut self,
        guest: Option<u32>,
        victim: &horizon_client::advancements::EntityView,
        direct: horizon_client::advancements::EntityView,
        damage: f32,
    ) {
        let Some(conn) = guest.filter(|c| self.lan_acting != Some(*c)) else {
            self.player_hit(victim, "minecraft:trident", Some(direct), damage);
            return;
        };
        self.as_guest(conn, |g| {
            g.player_hit(victim, "minecraft:trident", Some(direct), damage)
        });
    }
    /// `ServerPlayer.canHarmPlayer` of the guest `conn` with itself.
    fn may_harm_self(&self, conn: u32) -> bool {
        let guest = self.lan.as_ref().and_then(|host| host.hub.guest(conn));
        let team = guest.and_then(|g| self.score.board.players_team(&g.name));
        self.player_may_harm(team, team)
    }
    /// The connection of the guest whose entity id is `id`.
    fn trident_guest_conn(&self, id: u32) -> Option<u32> {
        self.lan
            .as_ref()?
            .hub
            .guests
            .find_entity(id as i32, |_| true)
            .map(|g| g.conn)
    }
    /// `ThrownTrident.onHitEntity` on the guest `conn`: the hurt runs as them and
    /// `ServerPlayer.hurtServer` refuses it when the `pvp` game rule or their
    /// teams forbid it (`canHarmPlayer`); the trident bounces off either way.
    fn trident_hits_guest(
        &mut self,
        t: &ThrownTrident,
        conn: u32,
        damage: f32,
        owner: Option<Who>,
        attack: horizon_client::health::Attack,
    ) {
        // `damageSources().trident(this, owner)`: a mob that threw it is the causing
        // entity; with no owner there is none, so the attack is nobody's.
        let thrower = match owner {
            Some(Who::Mob(id)) if self.mobs.iter().any(|m| m.id == id) => Some(id),
            _ => None,
        };
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let team_of = |game: &Self, name: &str| game.score.board.players_team(name).cloned();
        let attacker = match t.guest {
            Some(c) => host.hub.guest(c).and_then(|g| team_of(self, &g.name)),
            None => self.player_team().cloned(),
        };
        let target = host.hub.guest(conn).and_then(|g| team_of(self, &g.name));
        let refused = !self.player_may_harm(target.as_ref(), attacker.as_ref())
            // Only a resolved player can make a PvP attack. A dispenser has no
            // owner, and a drowned has a UUID but no matching player.
            || (t.owner_uuid.is_some()
                && t.owner_uuid == self.player_uuid_of(t.guest)
                && !self.player_projectile_allowed(t.guest, conn));
        let shooter = self.player_attacker(t.guest);
        // `DamageSource.getSourcePosition`: where it hit.
        let from = [t.position.x, t.position.y, t.position.z];
        self.guest_hit_by(conn, |g| {
            g.with_attack(attack, |g| {
                g.combat.refuse_player_hit = refused;
                g.combat.projectile_attacker = shooter;
                g.combat.projectile_owner = thrower;
                // `applyItemBlocking` reads the direct entity's pierce level, and
                // a trident is an `AbstractArrow`: a dispensed Piercing trident
                // passes a raised shield (`hurt_player_from` takes the flag back).
                g.combat.piercing_hit = t.pierce_level > 0;
                let hurt = g.attack_hits_player(damage, from, "minecraft:trident");
                g.combat.refuse_player_hit = false;
                g.combat.projectile_attacker = None;
                g.combat.projectile_owner = None;
                // `ThrownTrident.onHitEntity` on a hurt player victim: the
                // trident stack's own post-attack effects land on them, in
                // their own game (as the generic path's guest scope does).
                if hurt {
                    g.projectile_weapon_post_attack(
                        Some(Who::Player),
                        &t.stack,
                        Who::Player,
                        "minecraft:trident",
                        "minecraft:trident",
                    );
                }
            })
        });
    }
    /// The players tridents fly back to or land at: this game's player and the
    /// guests in this level. A server has no player of its own, so its
    /// tridents belong to guests.
    fn trident_catchers(&self) -> Vec<Catcher> {
        let mut out = Vec::new();
        if let Some(eye) = self.eye_position() {
            let feet = self.player.as_ref().map_or(Vec3::ZERO, |p| p.position);
            out.push(Catcher {
                guest: None,
                id: 0,
                feet,
                eye: Vec3::new(eye[0], eye[1], eye[2]),
                touches: true,
                creative: self.creative,
                uuid: self.level.player_uuid,
            });
        }
        if let Some(host) = self.lan.as_ref() {
            for g in host
                .hub
                .guests
                .iter()
                .filter(|g| host.hub.here(g) && !g.won_game)
            {
                let [x, y, z] = g.position;
                out.push(Catcher {
                    guest: Some(g.conn),
                    id: g.entity_id,
                    feet: Vec3::new(x, y, z),
                    eye: Vec3::new(x, y + g.eye_height(), z),
                    touches: !g.dead && !g.spectator(),
                    creative: g.creative(),
                    uuid: Some(horizon_client::lan::playerdata::uuid_ints(g.uuid)),
                });
            }
        }
        out
    }
    /// `ThrownTrident.tryPickup` for a trident that has landed or is
    /// returning: the player takes the item (a creative thrower's trident is
    /// only removed). A full inventory leaves the trident where it is.
    /// False when it could not be given.
    fn trident_taken(&mut self, t: &ThrownTrident, by: &Catcher) -> bool {
        let creative_pickup = t.pickup == Pickup::CreativeOnly && by.creative;
        let returning_to_owner = t.no_physics && t.owner_uuid.is_some() && t.owner_uuid == by.uuid;
        if !creative_pickup {
            if t.pickup != Pickup::Allowed && !returning_to_owner {
                return false;
            }
            let mut observation = None;
            let rest = match by.guest {
                None => {
                    let inventory = self.inventory.clone();
                    let offhand = self.offhand.clone();
                    let rest = self.add_stack_to_inventory(t.stack.clone());
                    if rest.is_some() && !by.creative {
                        self.inventory = inventory;
                        self.offhand = offhand;
                    }
                    rest
                }
                Some(conn) => {
                    observation = self.provenance_trident_pickup_before(conn, t.id, &t.stack);
                    let rest = self.as_guest(conn, |g| {
                        let inventory = g.inventory.clone();
                        let offhand = g.offhand.clone();
                        let rest = g.add_stack_to_inventory(t.stack.clone());
                        if rest.is_some() && !by.creative {
                            g.inventory = inventory;
                            g.offhand = offhand;
                        }
                        rest
                    });
                    let Some(rest) = rest else {
                        return false;
                    };
                    rest
                }
            };
            if rest.is_some() && !by.creative {
                return false;
            }
            if let Some(observation) = observation {
                self.provenance_player_after(
                    observation,
                    horizon_core::provenance::Cause::Pickup,
                    None,
                );
            }
        }
        // Player.take, for a creative thrower's trident too: the clients near
        // play the pickup sound and fly the trident to its collector.
        if by.guest.is_some()
            && let Some(host) = self.lan.as_ref()
        {
            let at = [t.position.x, t.position.y, t.position.z];
            host.hub.take_item(t.id as i32, by.id, 1, at);
        }
        if by.guest.is_none() {
            let pitch = ((self.world.random.next_float() - self.world.random.next_float()) * 0.7
                + 1.0)
                * 2.0;
            self.audio.play(
                "minecraft:entity.item.pickup",
                Some([by.feet.x, by.feet.y, by.feet.z]),
                0.2,
                pitch,
            );
        }
        true
    }
    /// `AbstractArrow.stepMoveAndHit`'s `handlePortal`, once `t` has flown from `from` to `to`:
    /// None when a portal takes it out of the level, else the trident, to go on with what it hit.
    fn trident_past_portals(
        &mut self,
        index: usize,
        mut t: ThrownTrident,
        from: Vec3,
        to: Vec3,
    ) -> Option<ThrownTrident> {
        let mut sections = std::mem::take(&mut self.portals.level.sections);
        let way = (self.remote.is_none() && self.level_may_hold_portal(&mut sections))
            .then(|| self.portal_in_flight(&t, from, to, None, &mut sections))
            .flatten();
        self.portals.level.sections = sections;
        let Some(way) = way else {
            return Some(t);
        };
        // The mods see it in the level, where it flew to.
        let (id, velocity) = (t.id, t.velocity);
        t.position = to;
        self.tridents.insert(index.min(self.tridents.len()), t);
        self.entity_section_step(id, from.components(), to.components());
        if self.may_leave_by(id, way) || self.persist.removals.contains(&Target::Trident(id)) {
            return None;
        }
        // A mod keeps it here. One it also moved or turned is done for this tick.
        let index = (self.tridents.iter())
            .position(|t| t.id == id && (t.position, t.velocity) == (to, velocity))?;
        let mut t = self.tridents.remove(index);
        t.position = from;
        Some(t)
    }
    /// `Entity.applyEffectsFromBlocks`: apply movement effects before impact callbacks run.
    fn trident_block_effects(
        &mut self,
        t: &mut ThrownTrident,
        owner: Option<Who>,
        from: Vec3,
        to: Vec3,
    ) {
        use horizon_world::fluid::FluidKind;

        let (extinguished, put_out_by) = {
            let rain = self.arrow_rain();
            // Block-contact hooks are already delivered by the game's inside pass.
            let scene = self.arrow_scene(&rain);
            let (fall_distance, fire_ticks, facts) = (t.fall_distance, t.fire_ticks, scene.facts);
            // HoneyBlock.entityInside, at the end of the move; `doSlideMovement`
            // resets the fall.
            let (ticks, extinguished, visited_fluids, put_out_by) =
                scene.apply_block_effects(from, to, fall_distance, fire_ticks, |state, p, _| {
                    let name = &*facts.get(state).name;
                    // Entity.makeStuckInBlock forgets the fall.
                    if horizon_client::projectiles::stuck_speed_of(name).is_some() {
                        t.fall_distance = 0.0;
                    }
                    if name == "minecraft:honey_block"
                        && let Some(v) = horizon_client::projectiles::honey_slide(
                            t.velocity,
                            to,
                            t.on_ground,
                            0.5,
                            [p.x, p.y, p.z],
                        )
                    {
                        t.velocity = v;
                        t.fall_distance = 0.0;
                    }
                    t.fall_distance
                });
            t.fire_ticks = ticks;
            // `Entity.updateFallDistanceAndCheckFallDamage`, after honey or other block effects.
            let dy = to.y - from.y;
            if dy < 0.0 {
                t.fall_distance -= dy;
            }
            if t.on_ground {
                t.fall_distance = 0.0;
            } else if t.was_touching_water
                || visited_fluids
                    .iter()
                    .any(|f| f.same_family(FluidKind::Water))
            {
                t.fall_distance *= 0.0;
            } else if t.was_touching_lava {
                t.fall_distance *= 0.5;
            }
            (extinguished, put_out_by)
        };
        for pos in put_out_by {
            let owner = (owner, t.guest, t.owner_uuid);
            if let Some(event) = self.projectile_reaction(owner, pos, BlockReaction::PutOut) {
                self.arrow_event(to, event);
            }
        }
        if extinguished {
            let pitch = 1.6 + (t.random.next_float() - t.random.next_float()) * 0.4;
            self.audio.play(
                "minecraft:entity.generic.extinguish_fire",
                Some([to.x, to.y, to.z]),
                0.7,
                pitch,
            );
        }
    }
    /// The trident's owner while another region or another level holds them: `Projectile.getOwner` finds a
    /// player anywhere on the server (`getEntityInAnyDimension`), but not one who watches the End credits
    /// (`showEndCredits` removes them). At most a tick old.
    fn trident_owner_elsewhere(&self, uuid: [i32; 4]) -> Option<Catcher> {
        let hub = &self.lan.as_ref()?.hub;
        let id = horizon_client::lan::playerdata::ints_uuid(uuid);
        let owner = |conn, id, [x, y, z]: [f64; 3], eye_height, touches, creative| Catcher {
            guest: Some(conn),
            id,
            feet: Vec3::new(x, y, z),
            eye: Vec3::new(x, y + eye_height, z),
            touches,
            creative,
            uuid: Some(uuid),
        };
        if let Some(g) = hub.guests.iter().find(|g| g.uuid == id) {
            if g.won_game {
                return None;
            }
            let touches = !g.dead && !g.spectator();
            return Some(owner(
                g.conn,
                g.entity_id,
                g.position,
                g.eye_height(),
                touches,
                g.creative(),
            ));
        }
        let far = hub.far_player(id)?;
        let place = far.place.filter(|place| !place.won_game)?;
        Some(owner(
            far.conn,
            far.entity_id as i32,
            place.position,
            place.eye_height,
            place.health > 0.0 && place.game_mode != horizon_client::lan::guest::SPECTATOR,
            place.game_mode == 1,
        ))
    }
    /// The player who owns `t`, if they are on the server, and its owner as an attacker.
    fn trident_owner(
        &self,
        t: &ThrownTrident,
        catchers: &[Catcher],
    ) -> (Option<Catcher>, Option<Who>) {
        let owner = t.owner_uuid.and_then(|uuid| {
            let here = catchers.iter().find(|c| c.uuid == Some(uuid)).copied();
            here.or_else(|| self.trident_owner_elsewhere(uuid))
        });
        let who = owner
            .map(|c| c.guest.map_or(Who::Player, |_| Who::Mob(c.id as u32)))
            .or_else(|| t.owner_uuid.and_then(|uuid| self.who_by_uuid(uuid)));
        (owner, who)
    }
    /// `Projectile.onHitBlock`: `BlockState.onProjectileHit` of the block `t` flew into, as its
    /// thrower. `t` is back in its list (at `index`) meanwhile, for the mods that hear the block;
    /// none when one discarded it.
    fn trident_block_reaction(
        &mut self,
        index: usize,
        t: ThrownTrident,
        owner: Option<Who>,
        block: BlockPos,
        at: Vec3,
        face: [i32; 3],
    ) -> Option<ThrownTrident> {
        let kind = ProjectileKind::Trident {
            critical: t.critical,
        };
        let mut hit = Projectile::new(kind, t.position, owner);
        hit.id = t.id;
        hit.guest = t.guest.filter(|_| owner == Some(Who::Player));
        hit.owner_uuid = t.owner_uuid;
        hit.can_break.clone_from(&t.can_break);
        hit.velocity = t.velocity;
        if let Some(arrow) = &mut hit.arrow {
            arrow.hit_speed = t.velocity.length();
        }
        let (id, burning) = (t.id, t.fire_ticks > 0);
        self.tridents.insert(index.min(self.tridents.len()), t);
        let pos = [block.x, block.y, block.z];
        let react = |g: &mut Self, hit: &Projectile| {
            let hitter = ProjectileHitter::of(hit);
            if let Err(error) = g.projectile_block_impact(&hitter, pos, at, face) {
                log::error!("trident block impact: {error}");
            }
            g.projectile_breaks_block(hit, pos);
            if burning {
                g.burning_projectile_hit(&hitter, hit.owner_uuid, pos);
            }
            let nbt = |g: &mut Self| g.command_target_nbt(Target::Trident(id));
            g.target_block_hit(&hitter, nbt, pos, at, face);
        };
        let as_guest = (hit.guest).and_then(|conn| self.as_guest_here(conn, |g| react(g, &hit)));
        if as_guest.is_none() {
            if hit.guest.is_some() {
                // They have left: it hits without a live owner (`guest_projectile_hit`).
                (hit.owner, hit.guest) = (None, None);
            }
            react(self, &hit);
        }
        if self.persist.removals.contains(&Target::Trident(id)) {
            return None;
        }
        let index = self.tridents.iter().position(|t| t.id == id)?;
        Some(self.tridents.remove(index))
    }
    pub(super) fn tick_tridents(&mut self) {
        if self.tridents.is_empty() {
            return;
        }
        self.native_trident_sizes();
        let catchers = self.trident_catchers();
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        let mut targets = self.projectile_targets();
        targets.extend(self.lan_projectile_targets());
        let ids: Vec<u32> = self.tridents.iter().map(|t| t.id).collect();
        let mut hint = 0;
        for id in ids {
            let Some(i) = (if self.tridents.get(hint).is_some_and(|t| t.id == id) {
                Some(hint)
            } else {
                self.tridents.iter().position(|t| t.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            let at = self.tridents[i].position;
            self.tridents[i].previous = at;
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                continue;
            }
            if !self.native_tick_pre_one(&mut round, id, "minecraft:trident") {
                continue;
            }
            // The hook had `&mut self`: find the trident again by id.
            let Some(i) = (if self.tridents.get(i).is_some_and(|t| t.id == id) {
                Some(i)
            } else {
                self.tridents.iter().position(|t| t.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            // A Pre hook may have discarded this trident: removal is only
            // queued, so it is still listed. Skip its tick body and Post
            // and leave it for the sweep.
            if self
                .persist
                .removals
                .contains(&super::commands::Target::Trident(id))
            {
                continue;
            }
            #[cfg(feature = "state-digest")]
            self.trace_dispatch(&self.tridents[i], false);
            let mut t = self.tridents.remove(i);
            t.previous = t.position;
            t.age += 1;
            if t.in_ground_time > 4 {
                t.dealt_damage = true;
            }
            // ThrownTrident.tick: Loyalty needs its owner, who is on the server.
            let (mut owner, mut owner_who) = self.trident_owner(&t, &catchers);
            let owner_eye = owner.map(|c| c.eye);
            if let Some(owner) = owner {
                t.guest = owner.guest;
            }
            // `ThrownTrident.tick`'s non-player owner (a drowned that threw
            // its Loyalty trident): its eye and `getBbWidth()`, for the
            // return pull and the discard at its eye. A dead or removed
            // owner is no acceptable return owner, so the trident flies on.
            let mob_owner = if owner.is_none() {
                t.owner_uuid.and_then(|uuid| match self.who_by_uuid(uuid) {
                    Some(Who::Mob(id)) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id && m.alive() && !m.removed)
                        .map(|m| {
                            (
                                Vec3::new(
                                    m.position.x,
                                    m.position.y + m.eye_height(),
                                    m.position.z,
                                ),
                                m.dims().0,
                            )
                        }),
                    _ => None,
                })
            } else {
                None
            };
            // `isAcceptibleReturnOwner` fails for a dead or spectating owner: the
            // trident drops as an item when it can be picked up, then goes.
            if t.loyalty > 0
                && (t.dealt_damage || t.no_physics)
                && owner.is_some_and(|c| !c.touches)
            {
                if t.pickup == Pickup::Allowed {
                    self.spawn_at_location(t.position, f64::from(0.1f32), t.stack.clone());
                }
                continue;
            }
            // `ThrownTrident.tick`: a returning trident whose owner is not
            // a player is discarded within `getBbWidth() + 1.0` of the
            // owner's eye (a player's is taken by the pickup below instead).
            if t.loyalty > 0
                && (t.dealt_damage || t.no_physics)
                && let Some((eye, width)) = mob_owner
                && t.position.distance(eye) < width + 1.0
            {
                continue;
            }
            let owner_eye = owner_eye.or_else(|| mob_owner.map(|(eye, _)| eye));
            if t.loyalty > 0
                && (t.dealt_damage || t.no_physics)
                && let Some(owner_eye) = owner_eye
            {
                t.no_physics = true;
                t.in_ground = false;
                let from = t.position;
                t.loyalty_pull(owner_eye);
                // The pull is a position update of its own, before the trident's move.
                let to = t.position;
                self.entity_section_step(t.id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
                if t.returning == 0 {
                    // `ThrownTrident.tick`: `playSound(TRIDENT_RETURN, 10, 1)`, the
                    // trident's own `getSoundSource()`: NEUTRAL, not PLAYERS.
                    self.audio.play_on(
                        SoundSource::Neutral.index(),
                        "minecraft:item.trident.return",
                        Some([t.position.x, t.position.y, t.position.z]),
                        10.0,
                        1.0,
                    );
                }
                t.returning += 1;
            }
            // AbstractArrow.tick opens here: with physics on, a position inside
            // the block's collision shape stops it.
            let inside = !t.no_physics && {
                let rain = self.arrow_rain();
                self.arrow_scene(&rain).inside_collision(t.position)
            };
            t.settle_inside_block(inside);
            // AbstractArrow.tick: `if (shakeTime > 0) --shakeTime;`.
            t.shake -= i32::from(t.shake > 0);
            // AbstractArrow clears cached water/rain before its stuck branch.
            let in_rain = {
                let rain = self.arrow_rain();
                self.arrow_scene(&rain).in_rain(t.position)
            };
            if t.was_touching_water || in_rain {
                t.fire_ticks = t.fire_ticks.min(0);
            }
            let stuck_tick = t.in_ground && !t.no_physics;
            // AbstractArrow.tick checks this before moving, and only its
            // flight branch reaches Projectile.tick (a stuck arrow does not).
            // `AbstractArrow.canHitEntity`: the owner's whole vehicle tree
            // is refused until the trident has left it, as the arrows are.
            let mut owner_tree: Vec<Who> = Vec::new();
            if !stuck_tick && !t.left_owner {
                let (tree, owner_boxes) = self.thrown_ridden(owner_who, &targets);
                owner_tree = tree;
                let swept = Aabb::new(
                    t.position.add_vector(Vec3::new(-HALF, 0.0, -HALF)),
                    t.position.add_vector(Vec3::new(HALF, 0.5, HALF)),
                )
                .expand_towards(t.velocity)
                .inflate(Vec3::new(1.0, 1.0, 1.0));
                t.left_owner = owner_boxes.iter().all(|bounds| !swept.intersects(*bounds));
            }
            if t.in_ground {
                // AbstractArrow.tick: `if (lastState != blockState && shouldFall())
                // startFalling();` (`blockState` is the block at its position).
                // Its `else tickDespawn()` counts `life` and discards at 1200
                // (`ThrownTrident.tickDespawn`: not for a Loyalty trident that
                // can be picked up).
                let mut falls = false;
                if !t.no_physics {
                    let rain = self.arrow_rain();
                    let scene = self.arrow_scene(&rain);
                    let state = scene.block(BlockPos::containing(t.position));
                    falls = t.last_state != Some(state) && t.should_fall(&scene);
                }
                if falls {
                    t.start_falling();
                } else if t.tick_despawn() {
                    // `discard()`: gone for everything after, so no block
                    // effects (`isAlive`) and no pickup this tick.
                    continue;
                }
                t.in_ground_time += 1;
                if !t.no_physics {
                    let at = t.position;
                    let thrower = owner.map(|_| Who::Player).or(owner_who);
                    self.trident_block_effects(&mut t, thrower, at, at);
                }
            } else if t.no_physics {
                t.turn_towards_movement();
                t.position = Vec3::new(
                    t.position.x + t.velocity.x,
                    t.position.y + t.velocity.y,
                    t.position.z + t.velocity.z,
                );
                // AbstractArrow.tick drags a noPhysics flight too (0.99 in air
                // and water alike), with no gravity.
                t.velocity = t.velocity.scale(f64::from(0.99f32));
            } else {
                t.turn_towards_movement();
                // `AbstractArrow.move`: the movement is clipped first
                // (`clipIncludingBorder`), and the entity search runs only
                // to where that clip stops, so a mob past a block face or
                // past the world border is not hit: the border branch of
                // `hitTargetOrDeflectSelf` below then runs instead.
                let from = t.position;
                let flight = t.velocity;
                let clip = clip_block_hit(
                    &self.world,
                    self.res.facts(),
                    self.collision,
                    from,
                    flight,
                    t.fall_distance,
                );
                let end = clip.map_or(from.add_vector(flight), |(at, _, _)| at);
                let border = border_stop(from, end, self.border.bounds());
                // The clipped segment the entity search runs along: from to
                // where the clip stops (the block face, or the border's
                // clamped stop point, which for a diagonal flight is not on
                // the flight ray — projecting it onto the ray would reach
                // past the border crossing).
                let stop = border.map_or(end, |b| b.at);
                let clipped = Vec3::new(stop.x - from.x, stop.y - from.y, stop.z - from.z);
                // Mobs on the path, then blocks.
                let mut hit_mob = None;
                // ProjectileUtil.computeMargin: the boxes it meets grow from
                // nothing to 0.3 over its first ticks.
                let margin = f64::from(((t.age as i32 - 2) as f32 / 20.0).clamp(0.0, 0.3));
                let grow = Vec3::new(margin, margin, margin);
                if !t.dealt_damage {
                    for m in self.mobs.iter().filter(|m| m.alive()) {
                        if !t.left_owner && owner_tree.contains(&Who::Mob(m.id)) {
                            continue;
                        }
                        if let Some(d) = segment_box(from, clipped, m.bounds().inflate(grow))
                            && hit_mob.is_none_or(|(_, best)| d < best)
                        {
                            hit_mob = Some((m.id, d));
                        }
                    }
                }
                // The players of a served world are targets too, the thrower
                // once the trident has left them and if they can harm
                // themselves (`canHarmPlayer`).
                if !t.dealt_damage {
                    for (who, b) in self.lan_projectile_targets() {
                        if let Who::Mob(id) = who
                            && let Some(conn) = self.trident_guest_conn(id)
                            && (Some(conn) != t.guest || self.may_harm_self(conn))
                            && (t.left_owner || !owner_tree.contains(&who))
                            && let Some(d) = segment_box(from, clipped, b.inflate(grow))
                            && hit_mob.is_none_or(|(_, best)| d < best)
                        {
                            hit_mob = Some((id, d));
                        }
                    }
                }
                // Boats, minecarts, primed TNT and armor stands that are not
                // markers are pickable too (`isPickable`).
                if !t.dealt_damage {
                    for (who, b) in self
                        .vehicle_targets()
                        .into_iter()
                        .chain(self.tnts.iter().map(|t| (Who::Mob(t.id), t.bounds())))
                        .chain(
                            self.armor_stands
                                .iter()
                                .filter(|a| !a.marker)
                                .map(|a| (Who::Mob(a.id), a.bounds())),
                        )
                    {
                        if let Who::Mob(id) = who
                            && (t.left_owner || !owner_tree.contains(&who))
                            && let Some(d) = segment_box(from, clipped, b.inflate(grow))
                            && hit_mob.is_none_or(|(_, best)| d < best)
                        {
                            hit_mob = Some((id, d));
                        }
                    }
                }
                // ProjectileImpactEvent for the mob hit: a canceled one does
                // nothing, and the trident stays where it would have hit.
                // Where the movement enters the mob's box, fixed before the
                // block effects (`AbstractArrow.stepMoveAndHit` keeps the hit
                // result while honey changes the motion).
                let hit_at = hit_mob.map(|(id, d)| {
                    let at = Vec3::new(
                        from.x + clipped.x * d,
                        from.y + clipped.y * d,
                        from.z + clipped.z * d,
                    );
                    (id, at)
                });
                let thrower = owner.map(|_| Who::Player).or(owner_who);
                let to = hit_at.map_or(stop, |(_, at)| at);
                self.trident_block_effects(&mut t, thrower, from, to);
                // A portal on the way comes before what the trident hit, and before this tick's
                // drag and gravity.
                let Some(here) = self.trident_past_portals(i, t, from, to) else {
                    if !self.persist.removals.contains(&Target::Trident(id)) {
                        self.native_tick_post_one(&round, id, "minecraft:trident");
                    }
                    continue;
                };
                t = here;
                let canceled_mob = if let Some((id, at)) = hit_at {
                    let Some((back, canceled)) =
                        self.native_trident_impact(i, t, Some(id), [0; 3], [0; 3], at)
                    else {
                        continue;
                    };
                    t = back;
                    // The mod may have given it another owner.
                    (owner, owner_who) = self.trident_owner(&t, &catchers);
                    canceled
                } else {
                    false
                };
                if canceled_mob {
                    // No damage, sound or deflection: it flies on.
                } else if let Some((id, at)) = hit_at {
                    // The trident stops where it met the box.
                    t.position = at;
                    // `Breeze.deflection`: a trident is not a wind charge, so
                    // `PROJECTILE_DEFLECTION` turns it around. `onHit` does not
                    // run, so the breeze takes no damage and Channeling never fires.
                    let breeze = self
                        .mobs
                        .iter()
                        .find(|m| m.id == id && m.alive() && m.species() == Species::Breeze);
                    if let Some(breeze) = breeze {
                        if t.deflected_by != Some(id) {
                            let sound_at =
                                [breeze.position.x, breeze.position.y, breeze.position.z];
                            self.audio.play(
                                "minecraft:entity.breeze.deflect",
                                Some(sound_at),
                                1.0,
                                1.0,
                            );
                            let jitter = t.random.next_float();
                            breeze_deflect(&mut t, jitter);
                            t.deflected_by = Some(id);
                        }
                    } else {
                        // ThrownTrident.getDamage: `EnchantmentHelper.modifyDamage` on 8
                        // (impaling hits `#sensitive_to_impaling`, the aquatic tag).
                        let victim = self
                            .mobs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.kind.id.clone())
                            .or_else(|| {
                                self.trident_guest_conn(id)
                                    .map(|_| "minecraft:player".to_owned())
                            })
                            .or_else(|| {
                                self.boats
                                    .iter()
                                    .find(|b| b.id == id)
                                    .map(|b| b.entity_type())
                            })
                            .or_else(|| {
                                self.carts
                                    .iter()
                                    .find(|c| c.id == id)
                                    .map(|c| c.kind.id().to_owned())
                            });
                        let ctx = EffectContext {
                            this: victim.as_deref(),
                            attacker: Some("minecraft:player"),
                            direct_attacker: Some("minecraft:trident"),
                            is_direct: true,
                            damage_type: Some("minecraft:trident"),
                            ..Default::default()
                        };
                        let attacker = self
                            .player_attacker(t.guest)
                            .map_or(self.own_entity_id() as u32, |s| s.0);
                        let damage =
                            self.evaluate_weapon_damage(&t.stack, Some((attacker, id)), ctx, 8.0);
                        t.dealt_damage = true;
                        let mut hurt_at = None;
                        // A guest catcher uses a mob id for collision, but the
                        // damage and statistics still belong to that player.
                        let thrower = owner.map(|_| Who::Player).or(owner_who);
                        let aim = self.attacker_aim(thrower);
                        // Resolve the owner after the impact hook. A dispenser's trident
                        // has no living attacker, even when a creative player is in place.
                        let mut attack = match owner_who {
                            Some(_) => self.attack_of_who(owner_who),
                            None => Default::default(),
                        };
                        if let Some(player) = owner {
                            attack.creative_player = player.creative;
                        }
                        attack.projectile = Some(t.id as i32);
                        attack.projectile_entity = Some((
                            "minecraft:trident",
                            [t.position.x, t.position.y, t.position.z],
                        ));
                        attack.projectile_is_arrow = true;
                        attack.projectile_motion = Some([t.velocity.x, t.velocity.z]);
                        Self::set_projectile_weapon(&mut attack, Some(&t.stack));
                        attack.direct_nbt = self
                            .predicate_nbt(|g| {
                                let uuid = g.uuid_for(t.id);
                                Some(g.trident_nbt(&t, uuid))
                            })
                            .map(std::sync::Arc::new);
                        let mut hurt_events = Vec::new();
                        let mut dealt = (0, 0);
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            let pending = super::mace::swap_dealt_stats(m, (0, 0));
                            let from = Some([t.position.x, t.position.y, t.position.z]);
                            let hurt = m.damage_projectile(
                                crate::game::entity::damage_level_of!(self, &attack),
                                damage,
                                Damage {
                                    kind: DamageKind::Trident,
                                    attacker: thrower,
                                    from,
                                    attacker_species: None,
                                    direct: true,
                                    // `SulfurCube.hurtServer`: a thrown
                                    // trident on fire lights an explosive
                                    // cube inside the hurt.
                                    direct_on_fire: t.fire_ticks > 0,
                                },
                                aim,
                                [t.velocity.x, t.velocity.z],
                            );
                            dealt = super::mace::swap_dealt_stats(m, pending);
                            if hurt {
                                hurt_at = Some([m.position.x, m.position.y, m.position.z]);
                            }
                            // The hurt's own sounds and events (a primed
                            // cube's `entity.tnt.primed` and `PRIME_FUSE`)
                            // go out now, inside the hurt: this tick runs
                            // before the mobs', so waiting for the mob-tick
                            // outbox drain would sound them after this
                            // trident's hit sound, reversing vanilla's order.
                            hurt_events = std::mem::take(&mut m.outbox);
                        }
                        let _ = self.handle_mob_events(hurt_events);
                        self.settle_creaking_hurt(id);
                        if let Some(player) = owner {
                            self.award_shot_stats(player.guest, dealt);
                        }
                        // ThrownTrident.onHitEntity on a boat or minecart:
                        // VehicleEntity.hurtServer takes the damage; an item
                        // frame's ItemFrame.hurtServer.
                        let creative = thrower_creative(
                            t.guest,
                            |conn| self.command_guest(conn),
                            self.creative,
                        );
                        // `ThrownTrident.onHitEntity`: the source's entity is
                        // the thrower (or the guest whose trident it is).
                        let cause = Some(t.guest.map_or(Target::Player, Target::Guest));
                        let causing = match t.guest {
                            Some(conn) => self.command_guest(conn).map_or(0, |g| g.entity_id),
                            None => self.own_entity_id(),
                        };
                        let source = horizon_client::health::HurtSource {
                            damage_type: "minecraft:trident",
                            causing,
                            direct: t.id as i32,
                            position: Some([t.previous.x, t.previous.y, t.previous.z]),
                        };
                        let vanilla = self.saved_refuses_damage(id, "minecraft:trident", creative);
                        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                            let kind = self.boats[i].entity_type();
                            if !crate::game::entity::damage_level_of!(self, scoped)
                                .invulnerability_check(
                                    horizon_client::health::Hurting::Entity(
                                        id as i32, &kind, source,
                                    ),
                                    vanilla,
                                )
                            {
                                // `damageSources().trident(this, owner)` names its thrower.
                                self.hurt_boat_by(i, damage, creative, cause);
                            }
                        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                            let kind = self.carts[i].kind.id();
                            if !crate::game::entity::damage_level_of!(self, scoped)
                                .invulnerability_check(
                                    horizon_client::health::Hurting::Entity(
                                        id as i32, kind, source,
                                    ),
                                    vanilla,
                                )
                            {
                                // `damageSources().trident(this, owner)`: the trident is the
                                // direct entity, so no piglin anger.
                                let by = t.guest.map_or(Target::Player, Target::Guest);
                                let hit = CartHit::attributed(Some(by));
                                self.hurt_cart(i, damage, creative, false, hit);
                            }
                        } else if self.armor_stands.iter().any(|a| a.id == id) {
                            // ArmorStand.hurtServer: `trident` always kills a stand.
                            let by = t.guest.map_or(Target::Player, Target::Guest);
                            self.command_damage_stand(id, "minecraft:trident", Some(by));
                        } else {
                            // ItemFrame.hurtServer: the item comes out, or the frame breaks.
                            self.projectile_hurts_frame_from(
                                id,
                                cause,
                                creative,
                                "minecraft:trident",
                            );
                        }
                        // ThrownTrident.onHitEntity on another player.
                        if let Some(conn) = self.trident_guest_conn(id) {
                            self.trident_hits_guest(&t, conn, damage, owner_who, attack);
                        }
                        // `minecraft:post_attack` of Channeling, on the victim.
                        if let Some(at) = hurt_at
                            && t.stack.enchantment_level("minecraft:channeling") > 0
                        {
                            self.channel_lightning(at, t.guest);
                        }
                        // `ThrownTrident.onHitEntity`:
                        // `doPostAttackEffectsWithItemSourceOnBreak` — the
                        // victim's worn loop answers the thrower (Thorns),
                        // then the trident item's attacker loop runs on the
                        // victim. Stock Fire Aspect and Bane refuse here
                        // for an owned trident: both require a direct
                        // source, and an owned trident's is indirect (its
                        // causing entity is the owner). An ownerless
                        // trident's causing entity is the trident itself,
                        // so its source is direct and they apply; a
                        // datapack effect without that requirement applies
                        // either way.
                        if hurt_at.is_some() {
                            let stack = t.stack.clone();
                            // `ThrownTrident.onHitEntity`:
                            // `damageSources().trident(this, owner)` — both
                            // loops answer the resolved owner: the mob for a
                            // mob's trident, nobody for an ownerless
                            // (dispenser) one, as the generic projectile
                            // path's `p.owner` already does. A guest thrower
                            // differs in form only: both loops run in their
                            // scope (`as_guest` below, or already this turn),
                            // where `Who::Player` is the guest, and the
                            // `owner_who` catcher encoding would name a mob
                            // id no lookup resolves there. Bursts match the
                            // generic path too: only this game's own
                            // player's trident bursts here.
                            let attacker = if t.guest.is_some() {
                                Some(Who::Player)
                            } else {
                                owner_who
                            };
                            let bursts = attacker == Some(Who::Player) && t.guest.is_none();
                            // Both loops answer the thrower, so a guest's
                            // run as them (`thrower_hit`): the victim's
                            // Thorns lands on the guest, not this game's
                            // player, and once they have left neither runs.
                            let post = |g: &mut Self| {
                                g.mob_post_attack(
                                    id,
                                    attacker,
                                    Some("minecraft:trident"),
                                    Some("minecraft:trident"),
                                );
                                g.item_post_attack(
                                    &stack,
                                    Who::Mob(id),
                                    attacker,
                                    "minecraft:trident",
                                    "minecraft:trident",
                                    bursts,
                                );
                            };
                            match t.guest.filter(|c| self.lan_acting != Some(*c)) {
                                Some(conn) => {
                                    self.as_guest(conn, post);
                                }
                                None => post(self),
                            }
                        }
                        if hurt_at.is_some()
                            && let Some(m) = self.mobs.iter().find(|m| m.id == id)
                        {
                            // LivingEntity.hurtServer: PLAYER_HURT_ENTITY.
                            let victim = self.mob_entity(m);
                            let direct =
                                self.projectile_view("minecraft:trident", t.position, |g| {
                                    let uuid = g.uuid_for(t.id);
                                    Some(g.trident_nbt(&t, uuid))
                                });
                            self.thrower_hit(t.guest, &victim, direct, damage);
                        }
                        // Projectile.onHit: the landing is heard, at the hit.
                        self.projectile_landed_by(
                            t.id,
                            Some(Who::Player),
                            t.guest,
                            [t.position.x, t.position.y, t.position.z],
                        );
                        // `ThrownTrident.onHitEntity`: `playSound(TRIDENT_HIT, 1, 1)`
                        // on the trident's NEUTRAL source.
                        self.audio.play_on(
                            SoundSource::Neutral.index(),
                            "minecraft:item.trident.hit",
                            Some([t.position.x, t.position.y, t.position.z]),
                            1.0,
                            1.0,
                        );
                        // ProjectileDeflection.REVERSE (half, reversed) scaled by
                        // (0.02, 0.2, 0.02).
                        t.velocity = Vec3::new(
                            t.velocity.x * (-0.02 * 0.5),
                            t.velocity.y * (-0.2 * 0.5),
                            t.velocity.z * (-0.02 * 0.5),
                        );
                    }
                } else {
                    // AbstractArrow.tick: the movement clip above
                    // (`clipIncludingBorder`, which stops a ray that would
                    // leave the world border on it instead), then
                    // `AbstractArrow.onHitBlock` on a hit. Block effects
                    // reach the clip location before onHitBlock backs off.
                    // `hitTargetOrDeflectSelf` on the border: REVERSE at 0.2,
                    // no `onHit`, so no impact hook, sound or sticking.
                    let clip = if let Some(stop) = border {
                        t.position = stop.at;
                        border_bounce(&mut t);
                        None
                    } else {
                        clip
                    };
                    // `hitTargetOrDeflectSelf` finds air where the trident's fire
                    // melted the powder snow: no `onHit`, and it flies on from there.
                    let melted = clip.filter(|(_, block, _)| {
                        let state = self.world.block(block.x, block.y, block.z);
                        self.res.facts().is_air(state)
                    });
                    let clip = clip.filter(|_| melted.is_none());
                    // ProjectileImpactEvent for the block hit: a canceled one
                    // doesn't stick the trident, which stays where it would
                    // have hit, still flying.
                    // The hook's `at` is the clip's hit location, before the back-off.
                    let canceled_block = if let Some((at, block, face)) = clip {
                        let cell = [block.x, block.y, block.z];
                        let Some((back, canceled)) =
                            self.native_trident_impact(i, t, None, cell, face, at)
                        else {
                            continue;
                        };
                        t = back;
                        (owner, owner_who) = self.trident_owner(&t, &catchers);
                        canceled
                    } else {
                        false
                    };
                    let hit_at = clip.map(|(at, _, _)| at);
                    let clip = clip.map(|(at, block, face)| (back_off(at, flight), block, face));
                    if canceled_block && let Some((stop, _, _)) = clip {
                        // One a mod moved stays where it put it.
                        if t.position == from {
                            t.position = stop;
                            t.canceled_impact_inside = true;
                        }
                    } else if let Some((stop, block, face)) = clip {
                        // AbstractArrow.onHitBlock: `lastState`, then the block
                        // reacts while the trident still has its speed.
                        t.last_state = Some(self.world.block(block.x, block.y, block.z));
                        if let Some(at) = hit_at {
                            let owner = owner.map(|_| Who::Player).or(owner_who);
                            let back = self.trident_block_reaction(i, t, owner, block, at, face);
                            let Some(back) = back else {
                                continue;
                            };
                            t = back;
                        }
                        // Projectile.onHit on a block: PROJECTILE_LAND at the
                        // block's centre.
                        self.projectile_landed_by(
                            t.id,
                            Some(Who::Player),
                            t.guest,
                            [
                                f64::from(block.x) + 0.5,
                                f64::from(block.y) + 0.5,
                                f64::from(block.z) + 0.5,
                            ],
                        );
                        if let Some(at) = hit_at
                            && t.stack.enchantment_level("minecraft:channeling") > 0
                        {
                            self.channel_rod_hit(block, at, t.guest);
                        }
                        // `ThrownTrident.hitBlockEnchantmentEffects`: the
                        // stack's datapack hit-block effects at the struck
                        // block, as on the generic trident path.
                        if let Some(at) = hit_at {
                            self.hit_block_enchantment_effects(
                                &t.stack,
                                block,
                                at,
                                "minecraft:trident",
                                owner.map(|_| Who::Player),
                                owner.and_then(|c| c.guest),
                            );
                        }
                        // 0.05 back along signum(movement), stopped, stuck, shaking.
                        t.position = stop;
                        t.velocity = Vec3::ZERO;
                        t.in_ground = true;
                        t.shake = 7;
                        // `AbstractArrow.onHitBlock`: `setCritArrow(false)`, `setPierceLevel(0)`.
                        t.critical = false;
                        t.pierce_level = 0;
                        let sound = t.hit_ground_sound();
                        self.audio
                            .play(&sound, Some([stop.x, stop.y, stop.z]), 1.0, 1.0);
                    } else if let Some((at, _, _)) = melted {
                        t.position = at;
                    } else if border.is_none() {
                        // A MISS moves the whole segment.
                        t.position =
                            Vec3::new(from.x + flight.x, from.y + flight.y, from.z + flight.z);
                    }
                }
                if !t.in_ground {
                    // A trident's water inertia (0.99) equals the air drag, a float in
                    // vanilla (`AbstractArrow.tick`); gravity 0.05.
                    let drag = f64::from(0.99f32);
                    let gravity = if t.no_gravity { 0.0 } else { 0.05 };
                    t.velocity = Vec3::new(
                        t.velocity.x * drag,
                        t.velocity.y * drag - gravity,
                        t.velocity.z * drag,
                    );
                }
            }
            if !t.no_physics {
                let half = 0.25;
                let bounds = Aabb::new(
                    t.position.add_vector(Vec3::new(-half, 0.0, -half)),
                    t.position.add_vector(Vec3::new(half, 0.5, half)),
                );
                self.entity_powder_snow_particles(
                    t.previous, t.position, bounds, t.velocity, false,
                );
            }
            // The stuck branch returns before Entity.baseTick. A flight that
            // just hit a block still reaches it, as does a noPhysics return.
            if !stuck_tick {
                t.first_tick = false;
                t.has_been_shot = true;
                let rain = self.arrow_rain();
                let scene = self.arrow_scene(&rain);
                t.was_touching_water = scene.in_water(t.position);
                t.was_touching_lava = scene.in_lava(t.position);
                // Entity.updateInWaterStateAndDoFluidPushing: resetFallDistance in water.
                if t.was_touching_water {
                    t.fall_distance = 0.0;
                }
                if t.fire_ticks > 0 {
                    t.fire_ticks -= 1;
                }
            }
            // playerTouch: stuck or returning tridents go back to a player.
            // ThrownTrident.playerTouch: only its owner takes it, or anyone
            // once the owner is not on the server (`getOwner() == null`), and
            // not while `AbstractArrow.shakeTime` still runs.
            if (t.in_ground || t.no_physics) && t.shake <= 0 {
                let near = |c: &&Catcher| {
                    c.touches
                        && (owner_who.is_none() || c.uuid == t.owner_uuid)
                        && (t.position.x - c.feet.x).abs() < 1.0
                        && (t.position.z - c.feet.z).abs() < 1.0
                        && t.position.y > c.feet.y - 1.0
                        && t.position.y < c.feet.y + 2.5
                };
                if let Some(by) = catchers.iter().find(near)
                    && self.trident_taken(&t, by)
                {
                    continue;
                }
            }
            let (id, from, to) = (t.id, t.previous, t.position);
            let insert_at = i.min(self.tridents.len());
            self.tridents.insert(insert_at, t);
            hint = insert_at + 1;
            self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            self.native_tick_post_one(&round, id, "minecraft:trident");
        }
    }
    /// ThrownTridentRenderer.
    pub(super) fn trident_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&ThrownTrident, &mut Vec<Vertex>) + '_ {
        // AbstractArrow.shouldRenderAtSqrDistance: ten times the default.
        let range = 10.0
            * super::entity_culling::default_range(
                glam::DVec3::splat(2.0 * HALF),
                self.view_scale(),
            );
        let draw = self.draw_tridents(camera);
        move |t, out| {
            // EntityRenderer.shouldRender; ThrownTridentRenderer grows the box by 1.5. One
            // only the ray scene's entity layer reaches is its alone (`ray_only`).
            let Some(sight) = self.standing_entity_sight(
                camera,
                super::entity_culling::at(t.previous),
                super::entity_culling::at(t.position),
                alpha,
                2.0 * HALF,
                2.0 * HALF,
                range,
                1.5,
            ) else {
                return;
            };
            let at = [
                t.previous.x + (t.position.x - t.previous.x) * alpha,
                t.previous.y + (t.position.y - t.previous.y) * alpha,
                t.previous.z + (t.position.z - t.previous.z) * alpha,
            ];
            // Frame generation and temporal upscaling follow its own flight and spin.
            self.mark_entity(out.len(), "minecraft:trident");
            self.mark_motion(out.len(), Self::MOTION_OBJECT | u64::from(t.id));
            let outline = self.drawn_outline(t.id, false, || "minecraft:trident");
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    t.id,
                    "minecraft:trident",
                    alpha as f32,
                    super::entity_culling::at(t.previous),
                    super::entity_culling::at(t.position),
                )
                .turned(None, [t.yaw, t.pitch])
                .aged(t.age as f32)
                .lit(horizon_client::block_entity_render::vertex_light(
                    self.trident_light(t),
                ))
                .seen(sight.camera)
                .outlined(outline)
            }) {
                return;
            }
            draw(t, at, sight.camera, outline, out);
        }
    }

    pub(super) fn pickup_trident_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        // ItemPickupParticle: a picked-up trident flying to its collector,
        // drawn with the render state extracted at partial tick 1.
        let taken = self.pickups.live.iter().filter_map(|p| match &p.taken {
            super::pickups::Taken::Trident(t) => {
                Some((&**t, super::pickups::position(p, alpha), true))
            }
            _ => None,
        });
        let draw = self.draw_tridents(camera);
        for (trident, at, seen) in taken {
            self.mark_entity(out.len(), "minecraft:trident");
            self.mark_motion(out.len(), Self::MOTION_OBJECT | u64::from(trident.id));
            let outline = self.drawn_outline(trident.id, false, || "minecraft:trident");
            draw(trident, at, seen, outline, out);
        }
        self.mark_motion(out.len(), 0);
    }

    fn trident_light(&self, t: &ThrownTrident) -> u8 {
        self.world.light(
            t.position.x.floor() as i32,
            t.position.y.floor() as i32,
            t.position.z.floor() as i32,
        )
    }

    /// Draws a trident at `at`, `seen` by the camera or by the ray scene alone, with the
    /// `outline` its caller resolved.
    pub(in crate::game) fn draw_tridents(
        &self,
        camera: glam::DVec3,
    ) -> impl Fn(&ThrownTrident, [f64; 3], bool, Option<u32>, &mut Vec<Vertex>) + '_ {
        let uv = self
            .gui
            .atlas
            .sprites
            .get("entity/trident/trident")
            .map(|r| [r.u0, r.v0, r.u1, r.v1]);
        // The texture's OptiFine emissive overlay, drawn again full bright.
        let glow = self
            .res
            .mob_data()
            .emissive
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .overlay("entity/trident/trident")
            .and_then(|e| self.gui.atlas.sprites.get(e))
            .map(|r| [r.u0, r.v0, r.u1, r.v1]);
        move |t, at, seen, outline, out| {
            let (Some(model), Some(uv)) = (&self.trident_model, uv) else {
                return;
            };
            let p = glam::DVec3::from_array(at) - camera;
            let base = glam::Mat4::from_translation(p.as_vec3())
                * glam::Mat4::from_rotation_y((t.yaw - 90.0).to_radians())
                * glam::Mat4::from_rotation_z((t.pitch + 90.0).to_radians());
            let l = self.trident_light(t);
            if t.fire_ticks > 0 && seen && !self.entity_flames_hidden(t.id, "minecraft:trident") {
                // The flames face the camera, turned round in the front view.
                let fire_yaw =
                    if self.camera_type == horizon_client::camera::CameraType::ThirdPersonFront {
                        self.yaw + 180.0
                    } else {
                        self.yaw
                    };
                horizon_client::fire_render::flames(
                    at,
                    0.5,
                    0.5,
                    camera,
                    fire_yaw,
                    &self.gui.atlas.sprites,
                    l,
                    out,
                );
            }
            let packed = (u32::from(l >> 4) * 16) | ((u32::from(l & 15) * 16) << 8);
            let poses = Poses::new(model);
            let start = out.len();
            // Each trident is a run of its own, past its flames: the group's mark reaches none.
            self.mark_entity_material(start, "minecraft:trident", false);
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                uv,
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
            if let Some(glow) = glow {
                let full = horizon_client::mobs::render::FULL_BRIGHT;
                horizon_client::mobs::render::draw(
                    model,
                    base,
                    &poses,
                    glow,
                    0xFFFF_FFFF,
                    full,
                    0,
                    out,
                );
            }
            // From the model on: the flames before it have no outline.
            if seen && let Some(rgb) = outline {
                self.mark_outline(&out[start..], rgb);
            }
            if seen {
                self.lit_entity(start..out.len());
            } else {
                self.ray_only(out, start);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::{
        PlayerMotion,
        native_projectiles::impact_probe::{Action, with_probe},
    };
    use horizon_client::mobs::Mob;
    use horizon_core::{geometry::Vec3, nbt::Tag};
    use std::sync::Arc;

    /// `AbstractArrow.tick`'s `clipIncludingBorder`, then the border branch of
    /// `hitTargetOrDeflectSelf`: a trident thrown at the world border stops on
    /// it and comes back at a tenth of its speed (`REVERSE` at 0.2), without
    /// `onHit`: no impact, no sticking.
    #[test]
    #[ignore = "daily"]
    fn a_trident_bounces_back_off_the_world_border() {
        with_probe(Action::Allow, true, |game, observed| {
            // The border's east edge at x = 3, short of the throw's 4.5.
            game.border.set_size(6.0);
            let mut t = super::ThrownTrident::remote(0, Vec3::new(0.5, 64.5, 0.5), 0.0, 0.0);
            t.velocity = Vec3::new(4.0, 0.0, 0.0);
            game.tridents.push(t);
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            game.tick_tridents();
            assert!(observed.hits.lock().unwrap().is_empty());
            let t = &game.tridents[0];
            assert!(!t.in_ground);
            assert!(t.needs_sync);
            assert_eq!(t.position.x, 3.0 - f64::from(1.0e-5_f32));
            assert_eq!(t.position.y, 64.5);
            // (4, 0, 0) * -0.1, then the air drag.
            assert_eq!(t.velocity.x, -0.4 * f64::from(0.99_f32));
        });
    }

    /// `AbstractArrow.move` clips the movement with `clipIncludingBorder`
    /// before the entity search, so a mob standing past the world border
    /// is not hit through it: the trident stops on the border and bounces
    /// instead, dealing no damage.
    #[test]
    #[ignore = "daily"]
    fn a_trident_does_not_hit_a_mob_past_the_world_border() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            // The border's east edge at x = 3, short of the pig at 4.2.
            game.border.set_size(6.0);
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mob = Mob::new(77, pig, Vec3::new(4.2, 64.0, 0.5), 0.0);
            let health = mob.health;
            game.mobs.push(mob);
            let mut t = super::ThrownTrident::remote(78, Vec3::new(0.5, 64.5, 0.5), 0.0, 0.0);
            t.velocity = Vec3::new(4.0, 0.0, 0.0);
            game.tridents.push(t);
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            game.tick_tridents();
            assert_eq!(game.mobs[0].health, health, "no hit through the border");
            let t = &game.tridents[0];
            assert!(!t.dealt_damage);
            assert!(!t.in_ground);
            assert_eq!(t.position.x, 3.0 - f64::from(1.0e-5_f32));
            // (4, 0, 0) * -0.1, then the air drag.
            assert_eq!(t.velocity.x, -0.4 * f64::from(0.99_f32));
        });
    }

    /// The same, on a diagonal flight: the border's stop point clamps x and
    /// z independently, so it is not on the flight ray; the entity search
    /// along the clipped segment (from to that stop) still ends at the
    /// border, and a pig whose box the original ray would enter past the
    /// border crossing is not hit — the trident bounces on the border.
    #[test]
    #[ignore = "daily"]
    fn a_trident_does_not_hit_a_mob_past_the_world_border_on_a_diagonal_flight() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            // The border's east and south edges at 3; the pig's box starts
            // at x = 3.2, which the (4, 0, 2) ray from (0.5, 64.5, 0.5)
            // would enter at 0.675, past the crossing at 0.625.
            game.border.set_size(6.0);
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mob = Mob::new(79, pig, Vec3::new(3.65, 64.0, 1.85), 0.0);
            let health = mob.health;
            game.mobs.push(mob);
            let mut t = super::ThrownTrident::remote(80, Vec3::new(0.5, 64.5, 0.5), 0.0, 0.0);
            t.velocity = Vec3::new(4.0, 0.0, 2.0);
            game.tridents.push(t);
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            game.tick_tridents();
            assert_eq!(game.mobs[0].health, health, "no hit through the border");
            let t = &game.tridents[0];
            assert!(!t.dealt_damage);
            assert!(!t.in_ground);
            assert_eq!(t.position.x, 3.0 - f64::from(1.0e-5_f32));
            assert_eq!(t.position.z, 2.5);
            // (4, 0, 2) * -0.1, then the air drag.
            assert_eq!(t.velocity.x, -0.4 * f64::from(0.99_f32));
            assert_eq!(t.velocity.z, -0.2 * f64::from(0.99_f32));
        });
    }

    /// `SpeleothemBlock.onProjectileHit`: a trident faster than 0.6 breaks pointed dripstone when
    /// its thrower may (`Player.mayBreak` refuses in adventure mode), and then falls.
    #[test]
    #[ignore = "daily"]
    fn a_players_trident_breaks_pointed_dripstone() {
        const SURVIVAL: i32 = 0;
        const ADVENTURE: i32 = 2;
        crate::game::native_guest_turn_tests::with_guests(|game| {
            let empty = horizon_client::chunk::Chunk::empty(0, 0);
            game.world.chunks.insert((0, 0), Arc::new(empty));
            let registry = &game.pack.assets.registry;
            let dripstone = registry.default_state("minecraft:pointed_dripstone");
            let dripstone = dripstone.unwrap();
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            for (mode, speed, far, breaks) in [
                (SURVIVAL, 1.0, false, true),
                (SURVIVAL, 0.5, false, false),
                (ADVENTURE, 1.0, false, false),
                // Another region holds the thrower.
                (ADVENTURE, 1.0, true, false),
            ] {
                game.world.set(8, 64, 8, dripstone).unwrap();
                let hub = &mut game.lan.as_mut().unwrap().hub;
                hub.update_guest(12, |g| g.game_mode = mode).unwrap();
                if far {
                    hub.publish_roster();
                    hub.guests.retain(|g| g.conn != 12);
                }
                let start = Vec3::new(8.1, 64.5, 8.5);
                let mut t = super::ThrownTrident::remote(83, start, 0.0, 0.0);
                t.velocity = Vec3::new(speed, 0.0, 0.0);
                t.owner_uuid = Some(horizon_client::lan::playerdata::uuid_ints(12));
                game.tridents.push(t);
                game.tick_tridents();
                let case = format!("mode {mode}, speed {speed}, far {far}");
                assert!(game.tridents[0].in_ground, "{case}");
                let left = game.world.block(8, 64, 8);
                assert_eq!(left != dripstone, breaks, "{case}");
                game.tick_tridents();
                assert_eq!(game.tridents[0].in_ground, !breaks, "{case}");
                game.tridents.clear();
            }
        });
    }

    /// The block-face arm of the same clip: `clipIncludingBorder` stops the
    /// movement at the block face before the entity search, so a pig behind
    /// a stone block on the flight path (no border involved) is not hit
    /// through the wall — the trident sticks in the block instead.
    #[test]
    #[ignore = "daily"]
    fn a_trident_does_not_hit_a_mob_past_a_block_face() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            game.world.set(2, 64, 0, stone).unwrap();
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mob = Mob::new(81, pig, Vec3::new(4.2, 64.0, 0.5), 0.0);
            let health = mob.health;
            game.mobs.push(mob);
            let mut t = super::ThrownTrident::remote(82, Vec3::new(0.5, 64.5, 0.5), 0.0, 0.0);
            t.velocity = Vec3::new(4.0, 0.0, 0.0);
            game.tridents.push(t);
            // The forced chunk ticks entities once its ticket is applied.
            game.tickets.update(None);
            game.tick_tridents();
            assert_eq!(game.mobs[0].health, health, "no hit through the block");
            let t = &game.tridents[0];
            assert!(!t.dealt_damage);
            assert!(t.in_ground, "stuck in the block short of the pig");
            assert_eq!(t.position.x, 2.0 - f64::from(0.05_f32));
            assert_eq!(t.position.y, 64.5);
            assert_eq!(t.position.z, 0.5);
            assert_eq!(t.velocity, Vec3::ZERO);
        });
    }

    /// `ThrownTrident.tick`: a returning Loyalty trident owned by a mob (a
    /// drowned that threw its own) is discarded within `getBbWidth() + 1.0`
    /// of the owner's eye — a drowned's width is 0.6, so at 1.0 block from
    /// its eye the trident is gone, dropped nowhere.
    #[test]
    #[ignore = "daily"]
    fn a_mob_owned_loyalty_trident_is_discarded_at_its_owners_eye() {
        with_probe(Action::Allow, true, |game, _observed| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let kind = game
                .res
                .mob_types()
                .get("minecraft:drowned")
                .unwrap()
                .clone();
            let mut mob = Mob::new(7, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
            mob.no_ai = true;
            game.mobs.push(mob);
            let uuid = [7, 0, 0, 0];
            game.persist.uuids.insert(7, uuid);
            let eye = Vec3::new(2.5, 64.0 + game.mobs[0].eye_height(), 2.5);
            let mut t =
                super::ThrownTrident::remote(9, eye.add_vector(Vec3::new(1.0, 0.0, 0.0)), 0.0, 0.0);
            (t.loyalty, t.dealt_damage) = (3, true);
            t.owner_uuid = Some(uuid);
            game.tridents.push(t);
            game.tickets.update(None);
            game.tick_tridents();
            assert!(game.tridents.is_empty(), "discarded at the owner's eye");
        });
    }

    /// `ThrownTrident.onHitEntity`:
    /// `doPostAttackEffectsWithItemSourceOnBreak` runs the trident item's
    /// attacker loop on the victim. Stock Fire Aspect does not ignite from
    /// an owned trident — its `is_direct` requirement fails, an owned
    /// trident's damage source is indirect — but a datapack `post_attack`
    /// ignite on the trident item with no such requirement does
    /// (4 seconds = 80 ticks).
    #[test]
    #[ignore = "daily"]
    fn a_tridents_own_post_attack_effects_run_on_the_victim() {
        use serde_json::json;
        crate::game::native_entity_refs::tests::with_game(|game| {
            // A datapack defining trident_test:hot: post_attack ignite, attacker -> victim.
            let root = std::env::temp_dir().join(format!(
                "horizon-trident-post-attack-{}",
                std::process::id()
            ));
            let pack = root.join("datapacks/postattack");
            let definitions = pack.join("data/trident_test/enchantment");
            std::fs::create_dir_all(&definitions).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"post_attack fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                root.join("datapacks.json"),
                r#"{"enabled":["file/postattack"],"disabled":[]}"#,
            )
            .unwrap();
            let definition = json!({
                "description": "fixture", "supported_items": "#minecraft:enchantable/trident",
                "weight": 1, "max_level": 1,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": {"minecraft:post_attack": [{
                    "enchanted": "attacker", "affected": "victim",
                    "effect": {"type": "minecraft:ignite", "duration": 4.0},
                }]},
            });
            std::fs::write(
                definitions.join("hot.json"),
                serde_json::to_vec(&definition).unwrap(),
            )
            .unwrap();
            game.world_root = root.clone();
            let stack = game.reload_datapacks(false, &[]).unwrap();
            let resources = game.options.resources.clone();
            game.world_tables = game
                .stage_world_tables(&stack, false, &resources)
                .unwrap()
                .0;
            assert!(
                game.stations()
                    .enchantments
                    .get("trident_test:hot")
                    .is_some(),
                "fixture enchantment did not load"
            );

            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            // The thrower's own trident below: without this its
            // `owner_uuid` would be `None` and it would be ownerless
            // (direct), not the player-owned (indirect) hit meant here.
            game.level.player_uuid = Some([92, 0, 0, 1]);
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let throw = |game: &mut super::Game<'_>,
                         mob_id: u32,
                         trident_id: u32,
                         enchant: &str,
                         feet: Vec3| {
                let mut mob = Mob::new(mob_id, kind.clone(), feet, 0.0);
                mob.no_ai = true;
                game.mobs.push(mob);
                let mut t = super::ThrownTrident::remote(
                    trident_id,
                    Vec3::new(feet.x - 1.0, feet.y + 0.5, feet.z),
                    0.0,
                    0.0,
                );
                t.stack.enchant(enchant, 1);
                t.velocity = Vec3::new(1.0, 0.0, 0.0);
                t.owner_uuid = game.level.player_uuid;
                game.tridents.push(t);
                game.tickets.update(None);
                game.tick_tridents();
            };
            // Stock Fire Aspect: indirect, so its requirement refuses it.
            throw(
                game,
                4242,
                4343,
                "minecraft:fire_aspect",
                Vec3::new(2.5, 64.0, 2.5),
            );
            assert_eq!(game.mobs[0].health, 2.0, "the hit itself landed");
            assert_eq!(game.mobs[0].fire_ticks, 0, "fire aspect needs a direct hit");
            // The datapack ignite on the trident item runs.
            throw(
                game,
                4244,
                4345,
                "trident_test:hot",
                Vec3::new(2.5, 64.0, 8.5),
            );
            assert_eq!(game.mobs[1].fire_ticks, 80, "4 seconds of fire");
            let _ = std::fs::remove_dir_all(root);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_trident_only_bypasses_invulnerability_for_its_creative_owner() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let mut player = PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap();
            player.entity_id = 41;
            game.player = Some(player);
            game.creative = true;
            game.level.player_uuid = Some([0, 0, 0, 41]);
            game.tickets.update(None);
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            for (owner, health) in [(None, 10.0), (game.level.player_uuid, 2.0)] {
                let mut pig = Mob::new(42, kind.clone(), Vec3::new(2.5, 64.0, 2.5), 0.0);
                pig.invulnerable_flag = true;
                game.mobs.push(pig);
                let mut shot =
                    super::ThrownTrident::remote(43, Vec3::new(1.5, 64.5, 2.5), 0.0, 0.0);
                shot.velocity = Vec3::new(1.0, 0.0, 0.0);
                shot.owner_uuid = owner;
                game.tridents.push(shot);
                game.tick_tridents();
                assert!(game.tridents.pop().unwrap().dealt_damage, "the trident hit");
                assert_eq!(game.mobs.pop().unwrap().health, health, "owner {owner:?}");
            }
        });
    }

    /// `ThrownTrident.onHitEntity` builds
    /// `damageSources().trident(this, owner == null ? this : owner)`: an
    /// ownerless (dispenser) trident is its own causing entity, so its
    /// source is direct and stock Fire Aspect's `is_direct` requirement
    /// passes where an owned trident's refuses it.
    #[test]
    #[ignore = "daily"]
    fn an_ownerless_trident_with_fire_aspect_ignites_its_victim() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let mut mob = Mob::new(4246, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
            mob.no_ai = true;
            game.mobs.push(mob);
            let mut t = super::ThrownTrident::remote(4347, Vec3::new(1.5, 64.5, 2.5), 0.0, 0.0);
            t.stack.enchant("minecraft:fire_aspect", 1);
            t.velocity = Vec3::new(1.0, 0.0, 0.0);
            t.owner_uuid = None;
            game.tridents.push(t);
            game.tickets.update(None);
            game.tick_tridents();
            let victim = &game.mobs[0];
            assert!(victim.health < 10.0, "the hit itself landed");
            assert!(
                victim.fire_ticks > 0,
                "an ownerless trident is direct, so fire aspect ignites"
            );
        });
    }

    /// `ThrownTrident.onHitEntity` builds its source from the resolved
    /// owner (`damageSources().trident(this, owner)`), so both post-attack
    /// loops answer that owner. A datapack ignite on the trident item that
    /// requires a drowned attacker fires only for a drowned's trident, and
    /// the victim's worn thornback damage lands on the drowned — never on
    /// this game's player. A player-owned trident answers the player
    /// instead, and an ownerless one's victim loop lands nowhere.
    #[test]
    #[ignore = "daily"]
    fn a_mob_owned_tridents_post_attack_answers_the_mob_owner_not_the_player() {
        use horizon_client::mobs::finalize;
        use serde_json::json;
        crate::game::native_entity_refs::tests::with_game(|game| {
            let root = std::env::temp_dir()
                .join(format!("horizon-trident-attacker-{}", std::process::id()));
            let pack = root.join("datapacks/postattack");
            let definitions = pack.join("data/trident_test/enchantment");
            std::fs::create_dir_all(&definitions).unwrap();
            std::fs::write(
                pack.join("pack.mcmeta"),
                r#"{"pack":{"description":"post_attack fixture"}}"#,
            )
            .unwrap();
            std::fs::write(
                root.join("datapacks.json"),
                r#"{"enabled":["file/postattack"],"disabled":[]}"#,
            )
            .unwrap();
            let hot = json!({
                "description": "fixture", "supported_items": "#minecraft:enchantable/trident",
                "weight": 1, "max_level": 1,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["mainhand"],
                "effects": {"minecraft:post_attack": [{
                    "enchanted": "attacker", "affected": "victim",
                    "requirements": {
                        "type": "minecraft:entity_properties", "entity": "attacker",
                        "predicate": {"minecraft:entity_type": "minecraft:drowned"},
                    },
                    "effect": {"type": "minecraft:ignite", "duration": 4.0},
                }]},
            });
            std::fs::write(
                definitions.join("drowned_hot.json"),
                serde_json::to_vec(&hot).unwrap(),
            )
            .unwrap();
            let thornback = json!({
                "description": "fixture", "supported_items": "#minecraft:enchantable/armor",
                "weight": 1, "max_level": 1,
                "min_cost": {"base": 1, "per_level_above_first": 0},
                "max_cost": {"base": 1, "per_level_above_first": 0},
                "anvil_cost": 1, "slots": ["chest"],
                "effects": {"minecraft:post_attack": [{
                    "enchanted": "victim", "affected": "attacker",
                    "effect": {
                        "type": "minecraft:damage_entity",
                        "damage_type": "minecraft:thorns",
                        "min_damage": 2.0, "max_damage": 2.0,
                    },
                }]},
            });
            std::fs::write(
                definitions.join("thornback.json"),
                serde_json::to_vec(&thornback).unwrap(),
            )
            .unwrap();
            game.world_root = root.clone();
            let stack = game.reload_datapacks(false, &[]).unwrap();
            let resources = game.options.resources.clone();
            game.world_tables = game
                .stage_world_tables(&stack, false, &resources)
                .unwrap()
                .0;
            assert!(
                game.stations()
                    .enchantments
                    .get("trident_test:drowned_hot")
                    .is_some(),
                "fixture enchantment did not load"
            );
            assert!(
                game.stations()
                    .enchantments
                    .get("trident_test:thornback")
                    .is_some(),
                "fixture thornback did not load"
            );

            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.level.player_uuid = Some([92, 0, 0, 1]);
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            let drowned = game
                .res
                .mob_types()
                .get("minecraft:drowned")
                .unwrap()
                .clone();
            // The mob owner, far from every victim's path.
            let mut owner_mob = Mob::new(9101, drowned, Vec3::new(0.5, 64.0, 20.5), 0.0);
            owner_mob.no_ai = true;
            game.mobs.push(owner_mob);
            let owner_uuid = [91, 0, 0, 1];
            game.persist.uuids.insert(9101, owner_uuid);

            let throw = |game: &mut super::Game<'_>,
                         victim_id: u32,
                         trident_id: u32,
                         feet: Vec3,
                         owner: Option<[i32; 4]>| {
                let mut mob = Mob::new(victim_id, pig.clone(), feet, 0.0);
                mob.no_ai = true;
                mob.add_effect("minecraft:absorption", 600, 0);
                mob.absorption = 1.0;
                let mut chest = super::ItemStack::new("minecraft:iron_chestplate", 1);
                chest.enchant("trident_test:thornback", 1);
                finalize::set_item_stack(&mut mob, finalize::CHEST, chest);
                game.mobs.push(mob);
                let mut t = super::ThrownTrident::remote(
                    trident_id,
                    Vec3::new(feet.x - 1.0, feet.y + 0.5, feet.z),
                    0.0,
                    0.0,
                );
                t.stack.enchant("trident_test:drowned_hot", 1);
                t.velocity = Vec3::new(1.0, 0.0, 0.0);
                t.owner_uuid = owner;
                game.tridents.push(t);
                game.tickets.update(None);
                game.tick_tridents();
            };
            let mob_health = |game: &super::Game<'_>, id: u32| {
                game.mobs.iter().find(|m| m.id == id).unwrap().health
            };
            let mob_fire = |game: &super::Game<'_>, id: u32| {
                game.mobs.iter().find(|m| m.id == id).unwrap().fire_ticks
            };
            let player_health =
                |game: &super::Game<'_>| game.player.as_ref().unwrap().health.health();

            // Player-owned: the ignite's drowned-attacker requirement
            // refuses, and the thornback answers this game's player.
            let before = player_health(game);
            throw(
                game,
                9201,
                9301,
                Vec3::new(2.5, 64.0, 2.5),
                game.level.player_uuid,
            );
            assert!(mob_health(game, 9201) < 10.0, "the hit itself landed");
            assert_eq!(mob_fire(game, 9201), 0, "attacker is the player");
            let absorbed = |game: &super::Game<'_>| {
                game.stats.get("custom", "minecraft:damage_dealt_absorbed")
            };
            assert_eq!(absorbed(game), 10);
            assert!(
                player_health(game) < before,
                "thornback answers the player owner"
            );

            // Mob-owned: the ignite fires for the drowned attacker, and
            // the thornback lands on the drowned owner, not the player.
            let player_before = player_health(game);
            let owner_before = mob_health(game, 9101);
            throw(
                game,
                9202,
                9302,
                Vec3::new(2.5, 64.0, 8.5),
                Some(owner_uuid),
            );
            assert!(mob_health(game, 9202) < 10.0, "the hit itself landed");
            assert_eq!(mob_fire(game, 9202), 80, "attacker is the drowned owner");
            assert_eq!(absorbed(game), 10, "a drowned's hit is not the player's");
            assert!(
                mob_health(game, 9101) < owner_before,
                "thornback lands on the mob owner"
            );
            assert_eq!(
                player_health(game),
                player_before,
                "thornback does not land on this game's player"
            );

            // Ownerless (a dispenser's): the hit lands and the item loop
            // runs, but no attacker answers the victim's loop.
            let player_before = player_health(game);
            let owner_before = mob_health(game, 9101);
            throw(game, 9203, 9303, Vec3::new(2.5, 64.0, 14.5), None);
            assert!(mob_health(game, 9203) < 10.0, "the hit itself landed");
            assert_eq!(mob_fire(game, 9203), 0, "no drowned attacker");
            assert_eq!(absorbed(game), 10, "a dispenser has no player owner");
            assert_eq!(player_health(game), player_before);
            assert_eq!(mob_health(game, 9101), owner_before);
            let _ = std::fs::remove_dir_all(root);
        });
    }

    /// `ThrownTrident.onHitEntity` into `SulfurCube.hurtServer`: a burning
    /// player-thrown trident primes an explosive cube inside the hurt, so
    /// `entity.tnt.primed` sounds before the knockback's hit sound, and both
    /// before the trident's own. `tick_tridents` runs before the mobs tick,
    /// so the hurt drains the cube's outbox itself instead of leaving them
    /// to the deferred mob-tick drain.
    #[test]
    #[ignore = "daily"]
    fn a_burning_thrown_trident_primes_a_sulfur_cube_before_its_hit_sound() {
        use horizon_client::mobs::sulfur_cube;
        with_probe(Action::Allow, true, |game, _observed| {
            sulfur_cube::set_tnt_explodes(true);
            let kind = game
                .res
                .mob_types()
                .get("minecraft:sulfur_cube")
                .unwrap()
                .clone();
            let mut mob = Mob::new(101, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
            // Grown (0.98 blocks high): a small one is below the trident's path.
            mob.extra.size = 2;
            mob.extra.set_body(Some("minecraft:tnt".into()));
            mob.extra.armor_attributes = game.motion.attributes.create(&mob.kind.id).map(Box::new);
            sulfur_cube::adopt_body(&mut mob);
            game.mobs.push(mob);
            let mut t = super::ThrownTrident::remote(102, Vec3::new(0.5, 64.9, 3.5), 0.0, 0.0);
            t.velocity = Vec3::new(0.0, 0.0, -3.0);
            t.fire_ticks = 100;
            // `SulfurCube.knockback` is silent for a trident nobody threw.
            t.owner_uuid = game.level.player_uuid;
            game.tridents.push(t);
            game.audio.capture = Some(Vec::new());
            game.tick_tridents();
            let heard = game.audio.capture.take().unwrap_or_default();
            let cube = game.mobs.iter().find(|m| m.id == 101).expect("the cube");
            assert!(sulfur_cube::primed(cube), "lit inside the hurt: {heard:?}");
            assert!(
                cube.outbox.is_empty(),
                "drained in the hurt, not at the mob tick: {:?}",
                cube.outbox
            );
            let at = |name: &str| heard.iter().position(|s| s.event.contains(name));
            let primed_at = at("entity.tnt.primed").expect("the primed sound plays in the hurt");
            let hit_at = at("item.trident.hit").expect("the trident's hit sound plays");
            let knock_at =
                at("sulfur_cube.explosive.hit").expect("the knockback's sound plays in the hurt");
            assert!(
                primed_at < knock_at && knock_at < hit_at,
                "primed, knocked, then the trident's hit sound: {heard:?}"
            );
        });
    }

    /// The trident is in the level while the mods hear its impact (the probe looks it up),
    /// so one of them can discard it there: it then hits nothing.
    #[test]
    #[ignore = "daily"]
    fn a_mod_can_cancel_or_discard_a_trident_in_its_impact() {
        for into_block in [false, true] {
            for action in [Action::Allow, Action::Cancel, Action::Discard] {
                with_probe(action, true, |game, observed| {
                    if into_block {
                        let stone = game
                            .pack
                            .assets
                            .registry
                            .default_state("minecraft:stone")
                            .unwrap();
                        game.world.set(0, 64, 0, stone).unwrap();
                    } else {
                        let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                        game.mobs
                            .push(Mob::new(101, pig, Vec3::new(0.5, 64.0, 0.5), 0.0));
                    }
                    let mut t =
                        super::ThrownTrident::remote(102, Vec3::new(0.5, 64.5, 3.5), 0.0, 0.0);
                    t.velocity = Vec3::new(0.0, 0.0, -4.0);
                    game.tridents.push(t);
                    game.tick_tridents();
                    assert_eq!(observed.hits.lock().unwrap().len(), 1);
                    let allowed = matches!(action, Action::Allow);
                    if into_block {
                        let stuck = game.tridents.iter().any(|t| t.in_ground);
                        assert_eq!(stuck, allowed, "stuck in the block");
                    } else {
                        assert_eq!(game.mobs[0].health < 10.0, allowed, "the pig is hurt");
                    }
                    let gone = matches!(action, Action::Discard);
                    assert_eq!(game.entity(102).is_none(), gone);
                });
            }
        }
    }

    /// A mod that gives a trident another owner in its impact: the hit and the ticks after it
    /// are the new owner's.
    #[test]
    #[ignore = "daily"]
    fn a_mod_can_give_a_trident_another_owner_in_its_impact() {
        use horizon_client::lan::playerdata::uuid_ints;
        struct GiveTo13;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for GiveTo13 {
            fn hears_projectile_impacts(
                &self,
                _: &dyn mod_api::Host,
                event: &mut mod_api::HearsProjectileImpactsEvent,
            ) {
                event.hears = true;
            }
            fn projectile_impact(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::ProjectileImpactEvent<'_>,
            ) -> mod_api::Flow {
                let owner = host.entity(13);
                let trident = host.entity(event.projectile).unwrap();
                let trident = host.projectile(trident).unwrap();
                assert!(trident.set_owner(host, owner));
                mod_api::Flow::Continue
            }
        }
        let mods = vec![mod_api::ModEntry::new("give-to-13", Box::new(GiveTo13))];
        mod_platform::testing::with_mods(mods.into(), || {
            crate::game::native_guest_turn_tests::with_guests(|game| {
                game.options.dedicated = Some(Vec::new());
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                game.block_ticks
                    .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
                    .unwrap();
                game.build_registries();
                game.set_allow_commands(true);
                assert!(game.run_command("forceload add 0 0"));
                assert!(game.run_command("setblock 8 64 8 stone"));
                let mut t = super::ThrownTrident::remote(102, Vec3::new(8.5, 64.5, 11.5), 0.0, 0.0);
                t.velocity = Vec3::new(0.0, 0.0, -4.0);
                (t.guest, t.owner_uuid) = (Some(12), Some(uuid_ints(12)));
                game.tridents.push(t);
                for _ in 0..2 {
                    game.tick_tridents();
                    let t = &game.tridents[0];
                    assert!(t.in_ground);
                    assert_eq!((t.guest, t.owner_uuid), (Some(13), Some(uuid_ints(13))));
                }
            });
        });
    }

    /// A guest's trident hits with that guest's abilities, whatever the
    /// server's own state (`local`) holds: a creative guest's trident discards
    /// the boat it breaks and knocks a framed item loose without a drop.
    #[test]
    fn a_guests_trident_hits_with_its_throwers_creative_mode() {
        use crate::game::native_player_death::tests::new_guest;
        let mut creative = new_guest(4, 104);
        creative.game_mode = horizon_client::lan::guest::CREATIVE;
        let survival = new_guest(5, 105);
        let hub = |conn: u32| [&creative, &survival].into_iter().find(|g| g.conn == conn);
        assert!(
            super::thrower_creative(Some(4), hub, false),
            "creative guest"
        );
        assert!(
            !super::thrower_creative(Some(5), hub, true),
            "survival guest"
        );
        assert!(
            !super::thrower_creative(Some(6), hub, true),
            "a thrower who left"
        );
        assert!(
            super::thrower_creative(None, hub, true),
            "this game's player"
        );
        assert!(!super::thrower_creative(None, hub, false));
    }

    /// `TridentItem.releaseUsing`'s sound: `pickHighestLevel` over the
    /// stack's `trident_sound` enchantments (clamped to the list), or the
    /// throw sound when none provides one — for a data pack's own list too.
    #[test]
    fn trident_sound_picks_the_highest_level_enchantments_sound() {
        use horizon_client::enchant::Enchantments;
        let definition = serde_json::json!({"effects": {
            "minecraft:trident_sound": ["test:soft", "test:loud"]
        }});
        let enchantments = Enchantments::default()
            .with_entries([("test:sound", &definition)])
            .unwrap()
            .unwrap();
        let mut stack = super::ItemStack::new("minecraft:trident", 1);
        assert_eq!(
            super::trident_sound(&enchantments, &stack),
            "minecraft:item.trident.throw",
            "no trident_sound enchantment: the throw sound"
        );
        stack.enchant("test:sound", 1);
        assert_eq!(super::trident_sound(&enchantments, &stack), "test:soft");
        stack.data_mut().enchantments[0].1 = 5;
        assert_eq!(
            super::trident_sound(&enchantments, &stack),
            "test:loud",
            "a level past the list clamps to its last entry"
        );
    }

    /// `ItemStack.nextDamageWillBreak` is component-aware: a trident at its
    /// last durability point refuses, but the same damage on an unbreakable
    /// or max_damage-removed trident throws.
    #[test]
    #[ignore = "daily"]
    fn an_unbreakable_trident_at_its_last_point_still_throws() {
        use crate::game::game_tests::tests::server_game;
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.player = Some(
            horizon_client::motion::PlayerMotion::new(
                game.motion,
                super::Vec3::new(4.5, 200.0, 4.5),
            )
            .unwrap(),
        );
        let mut stack = super::ItemStack::new("minecraft:trident", 1);
        stack.damage = 249;
        *game.held_mut() = Some(stack.clone());
        assert!(
            !game.use_trident(&stack),
            "one more throw would break a plain trident at 249/250"
        );
        stack.data_mut().set_other(
            "minecraft:unbreakable",
            Some(Tag::Compound(Default::default())),
        );
        *game.held_mut() = Some(stack.clone());
        assert!(game.use_trident(&stack), "unbreakable never breaks");
        game.using = None;
        game.release_trident(10);
        assert_eq!(game.tridents.len(), 1, "the unbreakable trident is thrown");
        assert_eq!(game.tridents[0].stack.damage, 249, "and takes no wear");

        let mut removed = super::ItemStack::new("minecraft:trident", 1);
        removed.damage = 249;
        removed.data_mut().set_other(
            "!minecraft:max_damage",
            Some(Tag::Compound(Default::default())),
        );
        *game.held_mut() = Some(removed.clone());
        assert!(
            game.use_trident(&removed),
            "without max_damage nothing can break either"
        );
    }

    /// `ThrownTrident(level, x, y, z, stack)`, the dispenser's and the
    /// ominous item spawner's: `AbstractArrow`'s constructor takes the trident
    /// as its own weapon, so a trident enchanted with Piercing flies with
    /// that pierce level, and saves it as `PierceLevel`.
    #[test]
    #[ignore = "daily"]
    fn a_dispensed_trident_pierces_by_its_own_piercing() {
        with_probe(Action::Allow, true, |game, _| {
            let shoot = |game: &mut crate::game::Game<'_>, piercing: Option<u32>| {
                let mut stack = super::ItemStack::new("minecraft:trident", 1);
                if let Some(level) = piercing {
                    stack.enchant("minecraft:piercing", level);
                }
                let at = Vec3::new(0.5, 70.5, 0.5);
                game.shoot_trident_item(at, [1.0, 0.0, 0.0], &stack, 1.1, 6.0, None);
                game.tridents.last().expect("a trident").pierce_level
            };
            assert_eq!(shoot(game, None), 0);
            assert_eq!(shoot(game, Some(3)), 3);
            // `(byte) pierceLevel`: past 127 the byte wraps.
            assert_eq!(shoot(game, Some(200)), -56);
        });
    }

    /// `LivingEntity.applyItemBlocking` lets past a raised shield any
    /// `AbstractArrow` whose pierce level is above 0, and a trident is one: a
    /// dispensed Piercing trident hurts a guest holding up a shield, where a
    /// plain one is blocked.
    #[test]
    #[ignore = "daily"]
    fn a_piercing_trident_passes_a_guests_raised_shield() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let hit = |game: &mut crate::game::Game<'_>, conn: u32, pierce: i8| {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(conn, |g| {
                        g.loaded = true;
                        g.load_timeout = 0;
                        g.yaw = 0.0;
                        g.offhand = Some(super::ItemStack::new("minecraft:shield", 1));
                    })
                    .unwrap();
                game.as_guest(conn, |g| {
                    g.using = Some((crate::game::shield::OFFHAND_SLOT, 20))
                })
                .unwrap();
                // In front of the guest at (3, 64, 5), who faces +z.
                let mut t =
                    super::ThrownTrident::remote(90 + conn, Vec3::new(3.0, 64.5, 8.0), 0.0, 0.0);
                t.previous = t.position;
                t.pierce_level = pierce;
                game.trident_hits_guest(
                    &t,
                    conn,
                    8.0,
                    None,
                    horizon_client::health::Attack::default(),
                );
                game.lan.as_ref().unwrap().hub.guest(conn).unwrap().health
            };
            assert_eq!(hit(game, 12, 0), 20.0, "the shield blocks a plain trident");
            assert_eq!(
                hit(game, 13, 1),
                12.0,
                "a Piercing trident passes the shield"
            );
        });
    }

    /// `Projectile.canHitEntity`: a trident falling back on the guest who threw
    /// it hits them once it has left them, and never before.
    #[test]
    #[ignore = "daily"]
    fn a_guests_trident_hits_its_thrower_only_after_leaving_them() {
        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.tickets.update(None);
            // The other guest stands away from the flight.
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.update_guest(13, |g| g.position = [12.0, 64.0, 12.0])
                .unwrap();
            hub.update_guest(12, |g| {
                g.loaded = true;
                g.load_timeout = 0;
            })
            .unwrap();
            for (left_owner, health) in [(false, 20.0), (true, 12.0)] {
                let mut t = super::ThrownTrident::remote(90, Vec3::new(3.0, 66.5, 5.0), 0.0, 0.0);
                t.velocity = Vec3::new(0.0, -1.0, 0.0);
                t.owner_uuid = Some(horizon_client::lan::playerdata::uuid_ints(12));
                t.guest = Some(12);
                t.left_owner = left_owner;
                game.tridents.clear();
                game.tridents.push(t);
                game.tick_tridents();
                let thrower = game.lan.as_ref().unwrap().hub.guest(12).unwrap();
                assert_eq!(thrower.health, health, "left: {left_owner}");
            }
        });
    }

    /// `ThrownTrident.tryPickup` leaves a trident in the world when `Inventory.add`
    /// cannot take it. The item is not converted into a second dropped entity.
    #[test]
    #[ignore = "daily"]
    fn a_full_inventory_does_not_take_a_trident() {
        with_probe(Action::Allow, true, |game, _| {
            game.inventory = vec![Some(super::ItemStack::new("minecraft:stone", 64)); 36];
            game.offhand = Some(super::ItemStack::new("minecraft:stone", 64));
            let mut trident = super::ThrownTrident::remote(17, Vec3::new(0.5, 65.0, 0.5), 0.0, 0.0);
            trident.stack = super::ItemStack::new("minecraft:trident", 1);
            trident.pickup = super::Pickup::Allowed;
            let catcher = super::Catcher {
                guest: None,
                id: 0,
                feet: Vec3::new(0.5, 64.0, 0.5),
                eye: Vec3::new(0.5, 65.62, 0.5),
                touches: true,
                creative: false,
                uuid: game.level.player_uuid,
            };
            assert!(!game.trident_taken(&trident, &catcher));
            assert!(game.dropped.is_empty());

            let mut creative = catcher;
            creative.creative = true;
            trident.pickup = super::Pickup::Allowed;
            assert!(game.trident_taken(&trident, &creative));
            assert!(game.dropped.is_empty());
        });
    }

    /// `EnchantmentHelper.getTridentSpinAttackStrength`: a plain trident has no spin, Riptide
    /// I gives 1.5 and Riptide III gives 3.0 through the real vanilla definitions.
    #[test]
    #[ignore = "daily"]
    fn trident_spin_strength_comes_from_the_component() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let plain = super::ItemStack::new("minecraft:trident", 1);
            assert_eq!(game.trident_spin_strength(&plain), 0.0);
            let mut one = plain.clone();
            one.enchant("minecraft:riptide", 1);
            assert_eq!(game.trident_spin_strength(&one), 1.5);
            let mut three = plain;
            three.enchant("minecraft:riptide", 3);
            assert_eq!(game.trident_spin_strength(&three), 3.0);
        });
    }

    /// A stack can reach its final durability point after use began. The release
    /// guard is independent of admission, and short charges still do nothing.
    #[test]
    #[ignore = "daily"]
    fn trident_release_rechecks_stack_durability_after_charge() {
        use crate::game::{Audio, Options, Progress, Settings, load_resources};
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
                .join("trident-release"),
        );
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = super::Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.to_path_buf(),
            )),
            None,
        )
        .unwrap();
        game.player =
            Some(PlayerMotion::new(game.motion, super::Vec3::new(4.5, 200.0, 4.5)).unwrap());

        // `Entity.isInWaterOrRain` follows the live fluid interaction. The
        // player's feet can be in air at the water surface while the body is
        // still touching water, so the block at the feet is not sufficient.
        let mut riptide = super::ItemStack::new("minecraft:trident", 1);
        riptide.enchant("minecraft:riptide", 3);
        game.player.as_mut().unwrap().fluids.was_touching_water = true;
        *game.held_mut() = Some(riptide.clone());
        assert!(game.use_trident(&riptide));
        game.using = None;

        let mut stack = super::ItemStack::new("minecraft:trident", 2);
        stack.damage = 8;
        stack
            .data_mut()
            .set_other("minecraft:max_damage", Some(Tag::Int(10)));
        *game.held_mut() = Some(stack.clone());
        assert!(game.use_trident(&stack));
        assert!(game.using.is_some());
        game.held_mut().as_mut().unwrap().damage = 9;
        game.release_trident(10);
        assert!(game.tridents.is_empty());
        assert_eq!(game.held().unwrap().damage, 9);
        game.using = None;

        stack.damage = 249;
        stack
            .data_mut()
            .set_other("minecraft:max_damage", Some(Tag::Int(500)));
        stack
            .data_mut()
            .set_other("minecraft:max_stack_size", Some(Tag::Int(64)));
        *game.held_mut() = Some(stack.clone());
        assert!(game.use_trident(&stack));
        assert!(game.using.is_some());
        game.release_trident(9);
        assert!(game.tridents.is_empty());
        assert_eq!(game.held().unwrap().damage, 249);
        game.release_trident(10);
        assert_eq!(game.tridents.len(), 1);
        assert_eq!(game.tridents[0].stack.damage, 250);
        assert_eq!(game.tridents[0].stack.count, 1);
        assert!(!game.tridents[0].stack.stack_id.is_tracked());
        assert_eq!(game.held().unwrap().count, 1);
        assert_eq!(game.tridents[0].pickup, super::Pickup::Allowed);
        assert_eq!(game.tridents[0].owner_uuid, game.level.player_uuid);
        assert!(!game.tridents[0].has_been_shot);
        assert!(!game.tridents[0].left_owner);

        game.creative = true;
        game.using = None;
        let stack = super::ItemStack::new("minecraft:trident", 1);
        *game.held_mut() = Some(stack.clone());
        assert!(game.use_trident(&stack));
        game.release_trident(10);
        assert_eq!(game.tridents[1].pickup, super::Pickup::CreativeOnly);
        assert!(game.held().is_some());
    }

    /// #19797: a player standing on the ground who lets go of a Riptide trident
    /// keeps the launch its client made. The server lifts its own copy of the
    /// player too (`move(SELF, (0, 1.1999999, 0))`), as vanilla does, and sends
    /// the player nothing for it: a teleport there would stop the spin's motion.
    #[test]
    #[ignore = "daily"]
    fn a_guests_riptide_from_the_ground_lifts_its_server_copy_without_a_teleport() {
        use crate::game::native_sound_refs::tests::packets;
        use horizon_client::lan::PlayerSender;
        use horizon_protocol::packets::play::Clientbound as C;

        crate::game::native_guest_turn_tests::with_guests(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let (tx, rx) = std::sync::mpsc::channel();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(13, |g| {
                    g.sender = PlayerSender::new(tx, Arc::default());
                    g.on_ground = true;
                    (g.yaw, g.pitch) = (37.42, -16.72);
                })
                .unwrap();
            let mut riptide = super::ItemStack::new("minecraft:trident", 1);
            riptide.enchant("minecraft:riptide", 1);
            game.as_guest(13, |game| {
                game.player.as_mut().unwrap().fluids.was_touching_water = true;
                *game.held_mut() = Some(riptide);
                game.release_trident(10);
                let body = game.player.as_ref().unwrap();
                assert!(!body.ground.on_ground);
                assert_eq!(
                    body.velocity,
                    super::Vec3::new(-0.8729275465011597, 0.4315721392631531, 1.1409395933151245)
                );
            })
            .unwrap();
            let guest = game.lan.as_ref().unwrap().hub.guest(13).unwrap();
            assert_eq!(guest.position, [3.0, 64.0 + f64::from(1.1999999_f32), 5.0]);
            let teleports = packets(&rx)
                .into_iter()
                .filter(|p| matches!(p, C::PlayerPosition(_)))
                .count();
            assert_eq!(teleports, 0, "the lift was sent back as a teleport");
        });
    }

    /// Survival pickup rolls back a partial insertion, so a stacked projectile cannot duplicate
    /// the remainder by staying in the world after part of it entered the inventory.
    #[test]
    #[ignore = "daily"]
    fn a_partial_survival_pickup_does_not_duplicate_a_stacked_trident() {
        with_probe(Action::Allow, true, |game, _| {
            let mut slot = super::ItemStack::new("minecraft:trident", 63);
            slot.data_mut()
                .set_other("minecraft:max_stack_size", Some(Tag::Int(64)));
            // Room for one of the two: every other slot is full.
            game.inventory = vec![Some(super::ItemStack::new("minecraft:stone", 64)); 36];
            game.inventory[0] = Some(slot);
            game.offhand = None;

            let mut trident_stack = super::ItemStack::new("minecraft:trident", 2);
            trident_stack
                .data_mut()
                .set_other("minecraft:max_stack_size", Some(Tag::Int(64)));
            let mut trident = super::ThrownTrident::remote(17, Vec3::new(0.5, 65.0, 0.5), 0.0, 0.0);
            trident.stack = trident_stack;
            trident.pickup = super::Pickup::Allowed;
            let catcher = super::Catcher {
                guest: None,
                id: 0,
                feet: Vec3::new(0.5, 64.0, 0.5),
                eye: Vec3::new(0.5, 65.62, 0.5),
                touches: true,
                creative: false,
                uuid: game.level.player_uuid,
            };
            let before = game.inventory.clone();
            assert!(!game.trident_taken(&trident, &catcher));
            assert_eq!(game.inventory, before);
        });
    }

    /// An ominous item spawner's trident cannot be picked up. An ownerless
    /// shot of one item from a stack of two can be: the ledger gives the item
    /// an ID in the guest's inventory at once, and nothing raises an alert.
    #[test]
    #[ignore = "daily"]
    fn provenance_a_guest_cannot_take_a_spawners_trident_but_can_take_an_ownerless_one() {
        use crate::game::native_guest_turn_tests::with_guests;
        use horizon_core::provenance::{Actor, Loaded, Query, StackId};

        let dir = tempfile::tempdir().unwrap();
        with_guests(|game| {
            let Loaded::Active(sink) = horizon_antidupe::load_from_server_toml(
                "[antidupe]\nenabled=true\ntrack='all'\nlog=''",
                dir.path(),
            ) else {
                panic!("ledger did not open");
            };
            let hub = &mut game.lan.as_mut().unwrap().hub;
            hub.set_provenance(Some(sink.clone()));
            game.ominous_spawners.clear();
            game.tridents.clear();
            let (tag, _) = horizon_core::nbt::parse_snbt(
                "{Pos:[0.5d,80d,0.5d],item:{id:\"minecraft:trident\",count:2},spawn_item_after_ticks:1L}",
            )
            .unwrap();
            game.load_ominous_item_spawner(tag);
            let source = StackId::from_raw(sink.reserve(1).start);
            game.ominous_spawners
                .for_each_mut(|s| s.item.stack_id = source);
            game.tick_ominous_item_spawners();
            assert_eq!(game.tridents.len(), 1);
            assert_eq!(game.tridents[0].stack.count, 1);
            assert!(!game.tridents[0].stack.stack_id.is_tracked());

            let catchers = game.trident_catchers();
            let by = catchers.iter().find(|c| c.guest == Some(12)).unwrap();
            let t = game.tridents.remove(0);
            let before = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guest(12)
                .unwrap()
                .inventory
                .clone();
            assert_eq!(t.pickup, super::Pickup::Disallowed);
            assert!(!game.trident_taken(&t, by));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory,
                before
            );

            // TridentItem.asProjectile without an ominous owner, as used by a
            // projectile dispenser: keep the original ledger pickup control.
            let mut stack = super::ItemStack::new("minecraft:trident", 2);
            let source = StackId::from_raw(sink.reserve(1).start);
            stack.stack_id = source;
            game.shoot_trident_item(
                horizon_core::geometry::Vec3::new(0.5, 80.0, 0.5),
                [0.0, -1.0, 0.0],
                &stack,
                1.1,
                6.0,
                None,
            );
            let t = game.tridents.remove(0);
            assert_eq!(t.pickup, super::Pickup::Allowed);
            assert_eq!(t.owner_uuid, None);
            assert_eq!(t.stack.count, 1);
            assert!(!t.stack.stack_id.is_tracked());
            // As tick_tridents does: remove it from the list before taking it.
            assert!(game.trident_taken(&t, by));
            let hub = &game.lan.as_ref().unwrap().hub;
            let inventory = &hub.guest(12).unwrap().inventory;
            let taken = inventory
                .iter()
                .flatten()
                .find(|s| &*s.item == "minecraft:trident")
                .unwrap();
            assert!(taken.stack_id.is_tracked());
            assert!(!taken.stack_id.same_id(source));
            let trace = sink
                .query_as(0, &Query::Trace(taken.stack_id), 1, Actor::Server)
                .lines;
            assert!(
                trace
                    .iter()
                    .any(|l| l.contains(" home=PlayerSlot(12, ") && l.contains(" missing=None ")),
                "{trace:#?}"
            );
            let mut alerts = Vec::new();
            sink.alerts(&mut alerts);
            assert!(alerts.is_empty(), "{alerts:?}");
        });
    }
}
