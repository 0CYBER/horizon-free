//! Wind charges: the item a player throws (`WindChargeItem`), the charges
//! breezes shoot, and the burst they make (`ServerExplosion` with
//! `TRIGGER_BLOCK`: no damage, only knockback and the blocks that react).
use super::Game;
use super::dragon::{CRYSTAL_IDS, Crystal};
use super::entity::{Blast, Entity as _, finite_velocity_add, for_each_entity_mut};
use super::lan_particles::ExplosionPush;
use horizon_client::advancements::EntityView;
use horizon_client::chunk::LevelShape;
use horizon_client::join_seq::Joined as _;
use horizon_client::{
    Result,
    items::ItemStack,
    mobs::{Damage, DamageKind, Species, Who},
    particles::{ParticleOptions, ParticleType},
    projectiles::{Hit, Projectile, ProjectileKind},
};
use horizon_core::{
    geometry::{Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::level::PlayerContext;
use horizon_world::registry::BlockStateId;
use std::collections::BTreeSet;

/// `WindCharge.RADIUS` and the knockback multiplier of its damage calculator.
const PLAYER_RADIUS: f32 = 1.2;
const PLAYER_KNOCKBACK: f32 = 1.22;
/// `BreezeWindCharge.RADIUS`.
const BREEZE_RADIUS: f32 = 3.0;

/// A burst that reaches some entities only after their own tick: vanilla has
/// ticked them by the time the charge bursts, and here they tick after the
/// projectiles (`Game::apply_late_wind_pushes`).
pub(super) struct LateWindBurst {
    center: [f64; 3],
    radius: f32,
    multiplier: f64,
    blast: Blast,
    blocks: Vec<[i32; 3]>,
    /// The entities still to tick when it went off, by id.
    waiting: BTreeSet<u32>,
    /// Where its blocks' reaction starts in the tick's `LateWindChanges`:
    /// `hurtEntities` runs before `interactWithBlocks`, so its held pushes see
    /// the blocks without its own changes or those of the bursts after it.
    changes_from: usize,
}

/// The blocks the tick's bursts changed while pushes were held (a door one
/// opened, the other half, what a lever it flipped powered), in order: where,
/// before and after.
pub(super) type LateWindChanges = Vec<([i32; 3], BlockStateId, BlockStateId)>;

/// The blocks a burst's rays can cross to reach an entity it may push: the
/// feet within twice the radius of the centre, and the entity's box above
/// and around them (no late-ticking kind is two blocks across).
fn exposure_region(center: [f64; 3], radius: f32) -> impl Iterator<Item = [i32; 3]> {
    let reach = f64::from(radius) * 2.0 + 2.0;
    let lo = center.map(|c| (c - reach).floor() as i32);
    let hi = center.map(|c| (c + reach).floor() as i32);
    (lo[0]..=hi[0]).flat_map(move |x| {
        (lo[1]..=hi[1]).flat_map(move |y| (lo[2]..=hi[2]).map(move |z| [x, y, z]))
    })
}

/// The wind charges that met a boat or a minecart in a tick's projectile pass,
/// and the pearls that met an End crystal, as they were before it: one whose
/// target an earlier hit of the tick breaks ticks again without it
/// (`Game::broken_vehicle_retick`).
pub(super) struct VehicleWinds {
    vehicles: Vec<u32>,
    before: Vec<Projectile>,
    /// Each projectile that met a crystal, and that crystal's own id: the
    /// hit names its slot, which moves when an earlier hit destroys one.
    crystals: Vec<(u32, u32)>,
}
impl VehicleWinds {
    /// `p` before its tick, when it may come to need a second one.
    pub(super) fn before(&self, p: &Projectile, crystals: &[Crystal]) -> Option<Projectile> {
        let wind = matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        );
        let pearl = matches!(p.kind, ProjectileKind::EnderPearl);
        (wind && p.guest.is_none() && !self.vehicles.is_empty() || pearl && !crystals.is_empty())
            .then(|| p.clone())
    }
    /// Keeps `before` when the `hit` of `projectile`'s tick is a boat, a
    /// minecart or a crystal.
    pub(super) fn met(
        &mut self,
        projectile: u32,
        before: Option<Projectile>,
        hit: Hit,
        crystals: &[Crystal],
    ) {
        let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
        else {
            return;
        };
        let crystal = id
            .checked_sub(CRYSTAL_IDS)
            .and_then(|slot| crystals.get(slot as usize));
        if let Some(crystal) = crystal {
            self.crystals.push((projectile, crystal.id));
        }
        if crystal.is_some() || self.vehicles.contains(&id) {
            self.before.extend(before);
        }
    }
}

/// A burst `wind_burst` puts off until a guest's turn is over.
pub(super) struct Burst {
    center: [f64; 3],
    radius: f32,
    multiplier: f32,
    src: Source,
}
/// The burst's sound: the breeze's own for its charges and for a Wind Charged
/// mob's death, the player's charge's for a wind charge and a mace's Wind Burst.
const BREEZE_BURST: &str = "minecraft:entity.breeze.wind_burst";
const WIND_CHARGE_BURST: &str = "minecraft:entity.wind_charge.wind_burst";

/// What set a burst off, as much of `ServerExplosion`'s source as the burst
/// reads: the sound `ServerLevel.explode` was given, whether the source is a
/// breeze's charge (`canTriggerBlocks` needs mob griefing for that one alone),
/// whether it is a wind charge (`ServerPlayer.onExplosionHit`'s fall), whether
/// a mob is the indirect source (`VehicleEntity.ignoreExplosion`), and whether
/// the source is silent (`ServerLevel.explode`'s `playSound`).
#[derive(Clone, Copy)]
pub(super) struct Source {
    sound: &'static str,
    breeze: bool,
    wind_charge: bool,
    mob: bool,
    silent: bool,
    pub(super) cause: BurstCause,
    /// What the burst's `minecraft:explode` names as its source.
    pub(super) event: crate::game::sculk::BlastEventSource,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BurstCause {
    pub source: Option<u32>,
    pub owner: Option<u32>,
}

impl Source {
    pub(super) fn with_cause(self, cause: BurstCause) -> Self {
        Self { cause, ..self }
    }
    pub(super) fn with_event(self, event: crate::game::sculk::BlastEventSource) -> Self {
        Self { event, ..self }
    }
    /// `WindCharge.explode` and `BreezeWindCharge.explode`: the charge itself
    /// is the source, and a breeze's charge's indirect source is its breeze.
    pub(super) fn charge(breeze: bool, silent: bool) -> Self {
        Self {
            sound: if breeze {
                BREEZE_BURST
            } else {
                WIND_CHARGE_BURST
            },
            breeze,
            wind_charge: !breeze,
            mob: breeze,
            silent,
            cause: BurstCause {
                source: None,
                owner: None,
            },
            event: crate::game::sculk::BlastEventSource {
                source: None,
                owner: None,
                guest: None,
                exploding: false,
                source_bounds: None,
            },
        }
    }
    /// `WindChargedMobEffect.onMobRemoved`: the dying mob is the source, so it
    /// makes the breeze's sound while its blocks react whatever mob griefing
    /// says and vehicles stay put when it is off; a `Silent` mob's is mute.
    pub(super) fn wind_charged(player: bool, silent: bool) -> Self {
        Self {
            sound: BREEZE_BURST,
            breeze: false,
            wind_charge: false,
            mob: !player,
            silent,
            cause: BurstCause {
                source: None,
                owner: None,
            },
            event: crate::game::sculk::BlastEventSource {
                source: None,
                owner: None,
                guest: None,
                exploding: false,
                source_bounds: None,
            },
        }
    }
    /// The `minecraft:explode` of the Wind Burst enchantment: the attacker is
    /// the source, so it makes the wind charge's sound and its blocks react.
    pub(super) const WIND_BURST: Self = Self {
        sound: WIND_CHARGE_BURST,
        breeze: false,
        wind_charge: false,
        mob: false,
        silent: false,
        cause: BurstCause {
            source: None,
            owner: None,
        },
        event: crate::game::sculk::BlastEventSource {
            source: None,
            owner: None,
            guest: None,
            exploding: false,
            source_bounds: None,
        },
    };
}
/// Whether a wind push must wait for the entity's own tick: it joined before
/// the charge (`id` below the charge's), so vanilla has ticked it already this
/// game tick, and its kind ticks after the projectiles here.
/// Whether an orb, primed TNT or falling block at `key` in the tick order has
/// still to tick this tick: past the last one ticked (`done`), or held for the
/// late pass because it joined since the spawn packets (`announced`), however
/// far `done` went on past it (an orb that joined after it, #17269).
fn not_ticked_yet<T: PartialOrd>(
    ticks_after_projectiles: bool,
    waits_for_spawn_packet: bool,
    key: T,
    done: Option<T>,
    announced: T,
) -> bool {
    let deferred = waits_for_spawn_packet && key >= announced;
    ticks_after_projectiles && (deferred || done.is_none_or(|d| key > d))
}
fn push_waits_for_tick<T: PartialOrd>(
    ticks_after_projectiles: bool,
    joined: T,
    charge: Option<T>,
) -> bool {
    ticks_after_projectiles && charge.is_some_and(|c| joined < c)
}
/// `Projectile.deflect(REVERSE, entity, owner, false, 1.0)` of a breeze's
/// deflection, through the one engine path (`Projectile::deflect`). The turn's
/// float comes from the projectile's random. The owner stays; a hurting
/// projectile's acceleration power halves (`onDeflection`).
pub(super) fn reverse(p: &mut Projectile) {
    let owner = (p.owner, p.owner_uuid, p.guest);
    p.deflect(
        horizon_client::projectiles::Turn::Reverse,
        [1.0; 3],
        owner,
        false,
    );
}
/// `AbstractWindCharge.tick`: a charge whose block Y is above the level's
/// `getMaxY() + 30` bursts where it is, whatever it would have met. `shape`
/// is the level's own height, not the chunks' widened column
/// (`LevelShape::max_y` is `getMaxY() + 1`), and `getBlockY` is
/// `floor(y)`, so `floor(y) > getMaxY() + 30` is `y >= max_y + 30`.
pub(super) fn above_the_top(shape: LevelShape, y: f64) -> bool {
    y >= f64::from(shape.max_y() + 30)
}
/// Whether a block reacts to a wind charge's burst by being used. The rule is
/// the engine's (`horizon_world::level::flip`): the block's class and, for a
/// door or trapdoor, its `BlockSetType` flags — never the id.
fn triggers(data: &horizon_world::level::data::BlockData) -> bool {
    horizon_world::level::flip::flips_by_wind_charge(data)
}

/// The blocks a player's hand flips, which a guest's client predicts: the same
/// classes [`triggers`] walks, asking the hand's flag instead of the burst's.
pub(in crate::game) fn hand_operated(data: &horizon_world::level::data::BlockData) -> bool {
    horizon_world::level::flip::flips_by_hand(data)
}
impl Game<'_> {
    /// `Player.itemAttackInteraction` applies trigger-only held-item effects
    /// after an EnderDragonPart is successfully hit.
    pub(super) fn post_attack_dragon_burst(&mut self, dragon_id: u32) {
        if let Some(held) = self.held().cloned() {
            let origin = self
                .dragon
                .get(dragon_id)
                .map(|d| [d.position.x, d.position.y, d.position.z]);
            self.post_attack_bursts(
                &held,
                "minecraft:ender_dragon",
                origin,
                Some("minecraft:player"),
                "minecraft:player",
            );
        }
    }

    /// `ServerExplosion.hurtEntities` knockback for a trigger-only blast such
    /// as Wind Burst. The dragon is not in the normal entity lists, but its
    /// body still receives the blast impulse (without taking damage).
    pub(super) fn wind_burst_knockback(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        blocks: &[[i32; 3]],
    ) {
        self.each_dragon(None, |game, _| {
            game.wind_burst_dragon(center, radius, multiplier, blocks)
        });
    }
    fn wind_burst_dragon(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        blocks: &[[i32; 3]],
    ) {
        let Some(d) = self.dragon.as_ref() else {
            return;
        };
        let whole = d.whole_box();
        let (lo, hi) = (whole.min_position(), whole.max_position());
        let exposure = self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        let Some((id, mut push)) = self
            .dragon
            .as_ref()
            .and_then(|d| Some((d.id, d.explosion_knockback(center, radius, exposure)?)))
        else {
            return;
        };
        for component in &mut push {
            *component *= f64::from(multiplier);
        }
        self.native_explosion_knockback(self.dim.id(), center, blocks, Some(id), &mut push);
        // As in `explosion_hits_special`: the dragon is stored apart from
        // the mobs, so the finite gate is applied here whole or not at all.
        if let Some(d) = self.dragon.as_mut()
            && let Some(summed) =
                finite_velocity_add(d.velocity, Vec3::new(push[0], push[1], push[2]))
        {
            d.velocity = summed;
        }
    }

    /// `WindChargeItem.use`.
    pub(super) fn throw_wind_charge(&mut self, stack: &ItemStack) -> Result<bool> {
        let (Some(eye), Some(p)) = (self.eye_position(), self.player.as_ref()) else {
            return Ok(false);
        };
        let (on_ground, pos) = (p.ground.on_ground, p.position);
        let velocity = self.known_player_movement();
        let start = Vec3::new(pos.x, eye[1], pos.z);
        let mut proj = Projectile::new(ProjectileKind::WindCharge, start, Some(Who::Player));
        proj.shoot_from_rotation(self.pitch, self.yaw, 0.0, 1.5, 1.0, velocity, on_ground);
        self.spawn_projectile(proj, stack);
        let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
        // `level.playSound(null, player.getX/Y/Z, WIND_CHARGE_THROW, NEUTRAL,
        // ...)`: at the feet, not the eye the charge spawns at.
        self.audio.play_on(
            mod_api::SoundSource::Neutral.index(),
            "minecraft:entity.wind_charge.throw",
            Some([pos.x, pos.y, pos.z]),
            0.5,
            pitch,
        );
        self.award_stat("used", "minecraft:wind_charge", 1);
        self.swing_arm();
        if !self.creative
            && let Some(s) = self.held_mut().as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.held_mut() = None;
            }
        }
        Ok(true)
    }
    /// A wind charge meeting an entity or a block (or flying too high).
    pub(super) fn wind_charge_hit(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        let breeze = p.kind == ProjectileKind::BreezeWindCharge;
        let (radius, knockback) = if breeze {
            (BREEZE_RADIUS, 1.0)
        } else {
            (PLAYER_RADIUS, PLAYER_KNOCKBACK)
        };
        let center = match hit {
            Hit::Entity { who, at } => {
                self.wind_charge_damage(p, who);
                [at.x, at.y, at.z]
            }
            // onHitBlock: a quarter of a block out along the face.
            Hit::Block { at, face, .. } => [
                at.x + f64::from(face[0]) * 0.25,
                at.y + f64::from(face[1]) * 0.25,
                at.z + f64::from(face[2]) * 0.25,
            ],
            Hit::None => return Ok(()),
        };
        // The charge owner is the indirect source of the explosion.
        let owner = match p.owner {
            Some(Who::Player) => self.combat.enchantment_projectile_attacker.or_else(|| {
                self.player_entity_id_by_connection(p.guest)
                    .map(|id| id as u32)
            }),
            Some(Who::Mob(id)) => self.mobs.iter().any(|m| m.id == id).then_some(id),
            None => None,
        };
        let cause = BurstCause {
            source: Some(p.id),
            owner,
        };
        self.creatures.wind_source = Some(p.join_seq());
        let silent = self.entity_silent(p.id);
        // `level.explode(this, ...)`: the charge is the explode event's
        // source, its shooter the projectile's owner listeners hear.
        let event = self.projectile_blast_event(p.id, p.owner, p.guest);
        let burst = self.wind_burst(
            center,
            radius,
            knockback,
            Source {
                cause,
                event,
                ..Source::charge(breeze, silent)
            },
        );
        self.creatures.wind_source = None;
        burst
    }
    /// The boats and minecarts of this tick's projectile pass.
    pub(super) fn vehicle_winds(&self) -> VehicleWinds {
        VehicleWinds {
            vehicles: (self.boats.iter().map(|b| b.id))
                .chain(self.carts.iter().map(|c| c.id))
                .collect(),
            before: Vec::new(),
            crystals: Vec::new(),
        }
    }
    /// The hit to resolve for `p`. Vanilla ticks its entities one after the
    /// other, so a wind charge never meets a boat or a minecart that an earlier
    /// charge of the same tick broke (`Entity.canBeHitByProjectile`: alive):
    /// it flies on to the next one in its way, or past. Here the tick's hits
    /// were all found first, so such a charge (`winds` holds it as it was
    /// before the tick) ticks again now, without the broken vehicle. None: it
    /// met nothing this time and flies on. A pearl and an End crystal are the
    /// same; any other projectile on a crystal that is gone hits nothing there.
    pub(super) fn broken_vehicle_retick(
        &mut self,
        p: Projectile,
        mut hit: Hit,
        winds: &mut VehicleWinds,
    ) -> Option<(Projectile, Hit)> {
        let Hit::Entity {
            who: Who::Mob(id),
            at,
        } = hit
        else {
            return Some((p, hit));
        };
        if let Some(&(_, crystal)) = winds.crystals.iter().find(|(met, _)| *met == p.id) {
            let slot = self.crystals.iter().position(|c| c.id == crystal);
            // A slot no crystal has: `hit_special` refuses it.
            let who = Who::Mob(slot.map_or(u32::MAX, |slot| CRYSTAL_IDS + slot as u32));
            hit = Hit::Entity { who, at };
            if slot.is_some() {
                return Some((p, hit));
            }
        }
        let Some(k) = winds.before.iter().position(|w| w.id == p.id) else {
            return Some((p, hit));
        };
        let mut again = winds.before.swap_remove(k);
        if self.boats.iter().any(|b| b.id == id) || self.carts.iter().any(|c| c.id == id) {
            return Some((p, hit));
        }
        let mut targets = self.projectile_targets();
        if again.owner != Some(Who::Player) || super::lan_pvp::meets_players(&again.kind) {
            targets.extend(self.lan_projectile_targets());
        }
        self.drop_no_physics_stands(&again.kind, &mut targets);
        let border = Some(self.border.bounds());
        let (keep, hit) = {
            let w = self.mob_world_base(&[]);
            again.tick(&super::creatures::ProjWorld {
                w: &w,
                targets: &targets,
                border,
            })
        };
        // The first run of this tick already gave these.
        again.take_shoot_event();
        again.bubble_surfaces.clear();
        if keep {
            self.add_projectile(again.clone());
        }
        (hit != Hit::None).then_some((again, hit))
    }
    /// `AbstractWindCharge.onHitEntity`: one point of damage.
    fn wind_charge_damage(&mut self, p: &Projectile, who: Who) {
        let owner_breeze = matches!(p.owner, Some(Who::Mob(id))
            if self.mobs.iter().any(|m| m.id == id && m.species() == Species::Breeze));
        match who {
            Who::Player => {
                self.attack_hits_player(1.0, p.hit_source_position(), "minecraft:wind_charge");
            }
            // An ender dragon part takes the point of damage too; a crystal is
            // not hit (`AbstractWindCharge.canHitEntity`).
            Who::Mob(id) if self.hit_dragon_part(id).is_some() => {
                self.hit_special(
                    id,
                    1.0,
                    p.owner == Some(Who::Player),
                    horizon_client::mobs::DamageKind::WindCharge,
                    Some(p),
                );
            }
            // A boat or a minecart (`VehicleEntity.hurtServer`): the point of
            // damage shakes it, and the fifth one in a row breaks it.
            Who::Mob(id) if !self.mobs.iter().any(|m| m.id == id) => {
                self.hurt_vehicle(p, id, 1.0);
            }
            Who::Mob(id) => {
                // AbstractWindCharge.onHitEntity: `damageSources().windCharge`
                // (`minecraft:wind_charge`, whose message id is `mob`).
                let source = Damage {
                    kind: DamageKind::WindCharge,
                    attacker: p.owner,
                    from: Some([p.previous.x, p.previous.y, p.previous.z]),
                    attacker_species: owner_breeze.then_some(Species::Breeze),
                    direct: true,
                    direct_on_fire: false,
                };
                let mut hurt = false;
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    // Breeze.isInvulnerableTo: its own kind's charges.
                    if owner_breeze && m.species() == Species::Breeze {
                        return;
                    }
                    // Refused before the hurt, so the kill is not credited
                    // either; the burst of `wind_charge_hit` still goes off.
                    if horizon_client::mobs::wither::armor_refuses(m, &p.kind) {
                        return;
                    }
                    // `Mob.damage_by`: the charge itself is the direct
                    // entity (`windCharge(this, owner)`), which the source
                    // cannot carry, so a killing blow records it —
                    // Blowback reads it (#20394).
                    hurt = m.damage_by(
                        crate::game::entity::damage_level_of!(self, scoped),
                        1.0,
                        source,
                        p.kind.id(),
                    );
                }
                self.settle_creaking_hurt(id);
                if p.owner == Some(Who::Player) {
                    self.remember_mob_player_credit(id);
                }
                if hurt {
                    self.shot_post_attack(p, who, p.kind.id(), "minecraft:wind_charge");
                }
            }
        }
    }
    /// The exploded positions: rays through everything but the blocks that
    /// stop wind (`blocks_wind_charge_explosions`).
    fn wind_positions(&mut self, center: [f64; 3], radius: f32) -> Vec<[i32; 3]> {
        let stops = self
            .res
            .items()
            .block_tags
            .get("minecraft:blocks_wind_charge_explosions")
            .cloned()
            .unwrap_or_default();
        let (min_y, max_y) = (self.world.bottom_y(), self.world.top_y());
        let mut set: BTreeSet<[i32; 3]> = BTreeSet::new();
        for xx in 0..16 {
            for yy in 0..16 {
                for zz in 0..16 {
                    if !(xx == 0 || xx == 15 || yy == 0 || yy == 15 || zz == 0 || zz == 15) {
                        continue;
                    }
                    let mut d = [
                        f64::from(xx as f32 / 15.0 * 2.0 - 1.0),
                        f64::from(yy as f32 / 15.0 * 2.0 - 1.0),
                        f64::from(zz as f32 / 15.0 * 2.0 - 1.0),
                    ];
                    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    for c in &mut d {
                        *c /= len;
                    }
                    let mut power = radius * (0.7 + self.world.random.next_float() * 0.6);
                    let mut at = center;
                    while power > 0.0 {
                        let pos = [
                            at[0].floor() as i32,
                            at[1].floor() as i32,
                            at[2].floor() as i32,
                        ];
                        if pos[1] < min_y || pos[1] >= max_y {
                            break;
                        }
                        let name = &self
                            .res
                            .facts()
                            .get(self.world.block(pos[0], pos[1], pos[2]))
                            .name;
                        if stops.contains(&**name) {
                            power -= (3_600_000.0_f32 + 0.3) * 0.3;
                        }
                        if power > 0.0 {
                            set.insert(pos);
                        }
                        for i in 0..3 {
                            at[i] += d[i] * f64::from(0.3_f32);
                        }
                        power -= 0.225_000_01;
                    }
                }
            }
        }
        set.into_iter().collect()
    }
    /// The connections of the guests a wind burst at `center` swaps in, in row order: those in the level, loaded and
    /// alive, whose feet are within twice the radius. `wind_push_player` leaves anyone farther away alone, so only the
    /// guests in reach are swapped in. The rows whose box meets the cube around the burst come from the hub's box
    /// index (a guest's feet are inside its box, and the cube is a block wider than the reach, so every guest the test
    /// takes is among them), in row order, and the same test picks from them.
    pub(in crate::game) fn wind_reach_guests(&self, center: [f64; 3], radius: f32) -> Vec<u32> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let reach = f64::from(radius) * 2.0;
        let area = horizon_core::geometry::Aabb::new(
            Vec3::new(
                center[0] - reach - 1.0,
                center[1] - reach - 1.0,
                center[2] - reach - 1.0,
            ),
            Vec3::new(
                center[0] + reach + 1.0,
                center[1] + reach + 1.0,
                center[2] + reach + 1.0,
            ),
        );
        let mut rows: Vec<usize> = Vec::new();
        host.hub.guests.each_meeting(area, |i, _| rows.push(i));
        rows.sort_unstable();
        rows.dedup();
        rows.into_iter()
            .map(|i| &host.hub.guests[i])
            .filter(|g| wind_in_reach(&host.hub, g, center, reach))
            .map(|g| g.conn)
            .collect()
    }
    /// [`Self::wind_reach_guests`] from a walk over every guest: the reference the box index is compared with.
    #[cfg(test)]
    pub(in crate::game) fn wind_reach_guests_walk(
        &self,
        center: [f64; 3],
        radius: f32,
    ) -> Vec<u32> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let reach = f64::from(radius) * 2.0;
        host.hub
            .guests
            .iter()
            .filter(|g| wind_in_reach(&host.hub, g, center, reach))
            .map(|g| g.conn)
            .collect()
    }
    /// `ServerExplosion.hurtEntities` for a calculator that damages nothing:
    /// knockback scaled by distance, exposure and the multiplier. Returns the
    /// pushes the guests' clients add themselves: their own and the vehicle's
    /// they drive.
    fn wind_knockback(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
        blocks: &[[i32; 3]],
    ) -> Vec<ExplosionPush> {
        // ServerExplosion.shouldAffectBlocklikeEntities
        let blocklike = !src.breeze
            && !src.wind_charge
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING);
        // The player, then every other player in the level (LAN guests),
        // each swapped in as the player. In a guest's turn (a mace's wind
        // burst) the player is that guest.
        let own = self.wind_push_player(center, radius, multiplier, src, blocks);
        let pushes_player = |(conn, push)| ExplosionPush {
            conn,
            vehicle: None,
            push,
        };
        let own = self.lan_acting.zip(own).map(pushes_player);
        let mut pushed: Vec<_> = own.into_iter().collect();
        {
            let guests = self.wind_reach_guests(center, radius);
            for conn in guests {
                let push = self.as_guest(conn, |g| {
                    g.wind_push_player(center, radius, multiplier, src, blocks)
                });
                if let Some(Some(push)) = push {
                    pushed.push(pushes_player((conn, push)));
                }
            }
        }
        let multiplier = f64::from(multiplier);
        // Every other entity takes `Entity.pushFromExplosion` alike: its
        // distance is from its feet, its direction from its eyes. A kind sits
        // out where its `ignoreExplosion` says (items and visible stands for a
        // charge, vehicles for a mob's burst with mob griefing off).
        let burst = Blast {
            vehicles_ignore: src.mob
                && !self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            items_ignore: !blocklike,
            spared: None,
        };
        let source = self.creatures.wind_source;
        let (done, announced) = (self.ordered.done, self.ordered.announced);
        let mut waiting_ids = BTreeSet::new();
        let driven = self.vehicles_clients_move();
        let mut entities = self.take_entities();
        for_each_entity_mut!(entities, entity => {
            // ServerLevel ticks entities in the order they joined. One that
            // joined before the charge has ticked by now in vanilla, so the
            // burst finds it where that tick left it; here its kind ticks
            // after the projectiles, so the burst reaches it after that tick.
            // Where it ticks: where it joined, or where it started ticking again.
            let key = self.ordered.tick_key(entity.join_seq());
            let waiting = not_ticked_yet(
                entity.ticks_after_projectiles(),
                entity.waits_for_spawn_packet(),
                key,
                done,
                announced,
            );
            let driver = driven.iter().find(|&&(vehicle, _)| vehicle == entity.id());
            if let Some(&(vehicle, conn)) = driver {
                // The push goes to the driver, whose client moves the vehicle.
                if let Some(push) =
                    self.wind_push_on(&*entity, center, radius, multiplier, &burst, blocks)
                {
                    pushed.push(ExplosionPush {
                        conn,
                        vehicle: Some(vehicle),
                        push: [push.x, push.y, push.z],
                    });
                }
            } else if push_waits_for_tick(waiting, key, source) {
                waiting_ids.insert(entity.id());
            } else if let Some(push) =
                self.wind_push_on(&*entity, center, radius, multiplier, &burst, blocks)
            {
                entity.push_from_explosion(push);
            }
        });
        self.restore_entities(entities);
        if !waiting_ids.is_empty() {
            self.creatures.late_wind_pushes.push(LateWindBurst {
                center,
                radius,
                multiplier,
                blast: burst,
                blocks: blocks.to_vec(),
                waiting: waiting_ids,
                changes_from: self.creatures.late_wind_changes.len(),
            });
        }
        pushed
    }
    /// `ServerExplosion.hurtEntities` for one entity where it stands now:
    /// its distance is from its feet, its direction from its eyes. `None`
    /// when the burst leaves it alone.
    fn wind_push_on(
        &mut self,
        entity: &impl super::entity::Entity,
        center: [f64; 3],
        radius: f32,
        multiplier: f64,
        blast: &Blast,
        blocks: &[[i32; 3]],
    ) -> Option<Vec3> {
        if entity.ignores_explosion(blast) || !entity.pushed_by_wind() {
            return None;
        }
        let feet = entity.position();
        let to_feet = [feet.x - center[0], feet.y - center[1], feet.z - center[2]];
        let dist = (to_feet[0].powi(2) + to_feet[1].powi(2) + to_feet[2].powi(2)).sqrt()
            / f64::from(radius * 2.0);
        if dist > 1.0 {
            return None;
        }
        let b = entity.explosion_box();
        let (lo, hi) = (b.min_position(), b.max_position());
        let exposure = self.seen_percent(center, [lo.x, lo.y, lo.z], [hi.x, hi.y, hi.z]);
        // `(1.0 - knockbackResistance)` of a living entity (Blast Protection).
        let resistance = entity.explosion_knockback_resistance(&self.attribute_reads());
        let power = (1.0 - dist) * f64::from(exposure) * multiplier * (1.0 - resistance);
        let d = [
            to_feet[0],
            to_feet[1] + entity.explosion_eye_height(),
            to_feet[2],
        ];
        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let dir = if l < 1.0e-5 {
            [0.0; 3]
        } else {
            [d[0] / l, d[1] / l, d[2] / l]
        };
        let mut push = [dir[0] * power, dir[1] * power, dir[2] * power];
        let id = Some(entity.id());
        self.native_explosion_knockback(self.dim.id(), center, blocks, id, &mut push);
        Some(Vec3::new(push[0], push[1], push[2]))
    }
    /// The bursts `wind_knockback` held for entities that tick after the
    /// projectiles, measured now that those entities have ticked: one that
    /// moved out of reach is not pushed, one that moved into it is, and one
    /// its own tick removed is gone.
    pub(super) fn apply_late_wind_pushes(&mut self) {
        let late = std::mem::take(&mut self.creatures.late_wind_pushes);
        let changes = std::mem::take(&mut self.creatures.late_wind_changes);
        if late.is_empty() {
            return;
        }
        // The blocks the bursts changed go back as the first burst found them,
        // last change first (storage only: nothing else sees it), unless
        // something since changed them again; each burst then measures with
        // the changes of the bursts before it, and the rest come back after.
        let mut undone = vec![false; changes.len()];
        for (i, &([x, y, z], before, after)) in changes.iter().enumerate().rev() {
            undone[i] =
                self.world.block(x, y, z) == after && self.world.set_stored(x, y, z, before);
        }
        let mut redone = 0;
        let mut redo_to = |game: &mut Self, end: usize| {
            for i in redone..end.min(changes.len()) {
                let ([x, y, z], _, after) = changes[i];
                if undone[i] {
                    game.world.set_stored(x, y, z, after);
                }
            }
            redone = redone.max(end);
        };
        let mut entities = self.take_entities();
        // Every burst of the tick, one after the other.
        for b in &late {
            redo_to(self, b.changes_from);
            for_each_entity_mut!(entities, entity => {
                if b.waiting.contains(&entity.id())
                    && let Some(push) = self.wind_push_on(
                        &*entity,
                        b.center,
                        b.radius,
                        b.multiplier,
                        &b.blast,
                        &b.blocks,
                    )
                {
                    entity.push_from_explosion(push);
                }
            });
        }
        redo_to(self, changes.len());
        self.restore_entities(entities);
    }
    /// `ServerExplosion.hurtEntities` for the player: the push, less
    /// explosion knockback resistance, and `ServerPlayer.onExplosionHit`.
    /// Returns the push for players eligible for the explosion packet.
    fn wind_push_player(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
        blocks: &[[i32; 3]],
    ) -> Option<[f64; 3]> {
        if self.spectator() {
            return None;
        }
        let resistance = self
            .player
            .as_mut()
            .and_then(|p| p.attribute("minecraft:explosion_knockback_resistance").ok())
            .unwrap_or(0.0);
        let creative = self.creative;
        let p = self.player.as_ref()?;
        let feet = [p.position.x, p.position.y, p.position.z];
        let dist = ((feet[0] - center[0]).powi(2)
            + (feet[1] - center[1]).powi(2)
            + (feet[2] - center[2]).powi(2))
        .sqrt()
            / f64::from(radius * 2.0);
        let flying = creative && p.flying;
        if dist > 1.0 {
            return None;
        }
        let w = f64::from(p.dimensions.width) / 2.0;
        let h = f64::from(p.dimensions.height);
        let eye = [
            feet[0] - center[0],
            feet[1] + f64::from(p.dimensions.eye_height) - center[1],
            feet[2] - center[2],
        ];
        let exposure = self.seen_percent(
            center,
            [feet[0] - w, feet[1], feet[2] - w],
            [feet[0] + w, feet[1] + h, feet[2] + w],
        );
        let power = (1.0 - dist) * f64::from(exposure) * f64::from(multiplier) * (1.0 - resistance);
        let l = (eye[0] * eye[0] + eye[1] * eye[1] + eye[2] * eye[2]).sqrt();
        let mut push = if flying || l < 1.0e-5 {
            [0.0; 3]
        } else {
            eye.map(|d| d / l * power)
        };
        // `Player.isPushedByExplosions`: a passenger isn't, its vehicle is.
        let rides = self.riding.is_some();
        if !rides {
            self.native_explosion_knockback(self.dim.id(), center, blocks, None, &mut push);
        }
        let p = self.player.as_mut()?;
        // A rejected (non-finite) push leaves the velocity standing and is
        // not reported in the packet; the burst still reaches the player.
        let applied = match finite_velocity_add(p.velocity, Vec3::new(push[0], push[1], push[2])) {
            Some(summed) if !rides => {
                p.velocity = summed;
                true
            }
            _ => false,
        };
        // ServerPlayer.onExplosionHit: a wind charge's burst cancels the
        // fall; any other burst ends the grace of the last impulse.
        let at = p.position;
        // The moves accepted before a burst are checked after it here.
        let guest = self.lan_acting.zip(self.lan.as_mut());
        let waits = guest.and_then(|(conn, host)| {
            host.hub.update_guest(conn, |g| {
                let waits = !g.moves.is_empty();
                if waits {
                    g.bursts_after_moves.push((src.wind_charge, at));
                }
                waits
            })
        });
        if waits != Some(true) {
            p.impulse.set_ignore_fall_damage(src.wind_charge, Some(at));
        }
        // The cause is the charge that burst (`ServerExplosion.source`); a mace's
        // burst has none.
        let cause = if src.wind_charge {
            Some("minecraft:wind_charge")
        } else if src.breeze {
            Some("minecraft:breeze_wind_charge")
        } else {
            None
        }
        .map(|kind| EntityView {
            kind: kind.into(),
            position: center,
            ..EntityView::default()
        });
        self.adv.marks.blast = Some(([at.x, at.y, at.z], cause));
        (!flying && applied).then_some(push)
    }
    /// The burst: knockback, the blocks that react, the gust and the sound.
    pub(super) fn wind_burst(
        &mut self,
        center: [f64; 3],
        radius: f32,
        multiplier: f32,
        src: Source,
    ) -> Result<()> {
        // In a guest's turn (their charge landing, their mace's burst) the
        // host holds the other players (`as_guest`): the burst waits for the
        // turn to end so that it reaches every player, the guest too.
        if self.lan_acting.is_some() && self.lan.is_none() {
            self.creatures.wind_bursts.push(Burst {
                center,
                radius,
                multiplier,
                src,
            });
            return Ok(());
        }
        let cause = src.cause;
        if self.serving.is_some() || self.options.dedicated.is_some() {
            let start = mod_api::ExplosionStart::from(mod_api::__private::built::ExplosionStart {
                dimension: self.dim.id(),
                center,
                radius,
                fire: false,
                interaction: mod_api::BlockInteraction::TriggerBlock,
                // `DamageSources.explosion(source, owner)`.
                damage_type: if cause.source.is_some() && cause.owner.is_some() {
                    "minecraft:player_explosion"
                } else {
                    "minecraft:explosion"
                },
                source: cause.source,
                owner: cause.owner,
            });
            if self.explosion_start_cancelled(&start) {
                return Ok(());
            }
        }
        // ServerExplosion.explode: the blast is heard first, from its source.
        self.explode_event(center, src.event);
        let mut targets = self.wind_positions(center, radius);
        let pushed = self.wind_knockback(center, radius, multiplier, src, &targets);
        // While pushes are held (this burst's or an earlier one's of the tick),
        // the blocks their rays cross are kept as they are now, before they
        // react, for those pushes to be measured against.
        let region: BTreeSet<[i32; 3]> = self
            .creatures
            .late_wind_pushes
            .iter()
            .flat_map(|b| exposure_region(b.center, b.radius))
            .collect();
        let before: Vec<_> = region
            .into_iter()
            .map(|[x, y, z]| ([x, y, z], self.world.block(x, y, z)))
            .collect();
        self.wind_burst_knockback(center, radius, multiplier, &targets);
        let block_count = targets.len();
        // Explosion.canTriggerBlocks: a breeze's charge needs mob griefing.
        if !src.breeze
            || self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
        {
            // Util.shuffle(list, level.random)
            for i in (2..=targets.len()).rev() {
                let swap = self.world.random.next_int_bound(i as i32).unwrap_or(0) as usize;
                targets.swap(i - 1, swap);
            }
            let dimension = self.dim.id();
            self.native_wind_burst(dimension, center, &mut targets);
            for pos in targets {
                self.wind_trigger_block(pos)?;
            }
        }
        for ([x, y, z], was) in before {
            let now = self.world.block(x, y, z);
            if now != was {
                self.creatures.late_wind_changes.push(([x, y, z], was, now));
            }
        }
        // `ServerLevel.explode`'s `playSound`: a silent source's burst is mute,
        // and the pitch's two client draws only happen when it is heard.
        if !src.silent {
            let pitch = (1.0
                + (super::explosion::client_float() - super::explosion::client_float()) * 0.2)
                * 0.7;
            self.audio.play_on(
                mod_api::SoundSource::Blocks as usize,
                src.sound,
                Some(center),
                4.0,
                pitch,
            );
        }
        // Explosion.isSmall: below a radius of 2.
        let ty = if radius < 2.0 {
            ParticleType::GustEmitterSmall
        } else {
            ParticleType::GustEmitterLarge
        };
        self.particles
            .add(&ParticleOptions::simple(ty), center, [1.0, 0.0, 0.0]);
        self.lan_wind_burst(center, radius, block_count, &pushed);
        Ok(())
    }
    /// The bursts guests' turns put off.
    pub(super) fn flush_wind_bursts(&mut self) -> Result<()> {
        self.flush_smash_pushes();
        for b in std::mem::take(&mut self.creatures.wind_bursts) {
            self.wind_burst(b.center, b.radius, b.multiplier, b.src)?;
        }
        Ok(())
    }
    /// `ServerExplosion.interactWithBlocks` for a `TRIGGER_BLOCK` blast that
    /// is not a wind charge's burst (a mod's `ExplosionInteraction::Trigger`):
    /// the blocks, shuffled, react and none breaks. `canTriggerBlocks`: with a
    /// breeze's charge as the source they react only under mob griefing.
    pub(super) fn explosion_trigger_blocks(&mut self, targets: &mut [[i32; 3]]) -> Result<()> {
        // Util.shuffle(list, level.random)
        for i in (2..=targets.len()).rev() {
            let swap = self.world.random.next_int_bound(i as i32).unwrap_or(0) as usize;
            targets.swap(i - 1, swap);
        }
        let breeze = self.combat.explosion_source.is_some_and(|id| {
            self.creatures
                .projectiles
                .iter()
                .any(|p| p.id == id && p.kind == ProjectileKind::BreezeWindCharge)
        });
        if breeze
            && !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
        {
            return Ok(());
        }
        for &pos in targets.iter() {
            self.wind_trigger_block(pos)?;
        }
        Ok(())
    }
    /// `BlockBehaviour.onExplosionHit` for `TRIGGER_BLOCK`: doors, gates,
    /// buttons, levers and bells react as if used; candles go out.
    fn wind_trigger_block(&mut self, pos: [i32; 3]) -> Result<()> {
        use horizon_world::level::classes::Class;
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let data = self.res.behaviours().data(state);
        let prop = |game: &Self, key: &str| {
            game.pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get(key).cloned())
        };
        if data.is(Class::AbstractCandle) {
            // AbstractCandleBlock.onExplosionHit: extinguish(null, ...), the
            // candle's own sound and a block-change game event; on this
            // client's own turn the wick smoke is drawn too, as the candle
            // click path draws it.
            let extinguished = self.with_level(|b, level, ticks| {
                b.extinguish_candle(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            if extinguished && self.lan_acting.is_none() {
                self.candle_smoke(pos, state);
            }
            self.process_level_events()?;
            return Ok(());
        }
        if !triggers(data) {
            return Ok(());
        }
        // BellBlock.onExplosionHit: attemptToRing with no direction, so the bell
        // rings toward its facing, not the face the burst came from,
        // powered or not.
        if data.is(Class::Bell) {
            self.with_level(|b, level, ticks| {
                b.bell_attempt_to_ring(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.process_level_events()?;
            return Ok(());
        }
        // Doors react in their lower half only; powered ones and pressed
        // buttons stay as they are.
        if data.is(Class::Door) && prop(self, "half").as_deref() != Some("lower") {
            return Ok(());
        }
        if prop(self, "powered").as_deref() == Some("true") && !data.is(Class::Lever) {
            return Ok(());
        }
        // FenceGateBlock.onExplosionHit toggles the gate without turning it
        // towards anyone, as a click would.
        if data.is(Class::FenceGate) {
            self.with_level(|b, level, ticks| {
                b.fence_gate_exploded(level, ticks, BlockPos::new(pos[0], pos[1], pos[2]))
            });
            self.process_level_events()?;
            return Ok(());
        }
        let at = Vec3::new(
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        );
        let player = PlayerContext {
            yaw: self.yaw,
            pitch: self.pitch,
            may_build: true,
            can_eat: false,
            game_master: false,
            respawn_point: None,
        };
        self.with_level(|b, level, ticks| {
            b.use_without_item(
                level,
                ticks,
                state,
                horizon_core::geometry::BlockHit {
                    block: BlockPos::new(pos[0], pos[1], pos[2]),
                    direction: Direction::Up,
                    location: at,
                    inside: false,
                },
                player,
            )
        });
        self.process_level_events()?;
        Ok(())
    }
    /// `WindChargeRenderer`: the spinning charge and its wind.
    pub(super) fn wind_charge_geometry(
        &self,
        p: &Projectile,
        at: glam::Vec3,
        light: u32,
        partial: f32,
        out: &mut Vec<horizon_client_render::render_geometry::Vertex>,
    ) {
        let Some(model) = self.entity_models.wind_charge.as_ref() else {
            return;
        };
        let Some(r) = self
            .gui
            .atlas
            .sprites
            .get("entity/projectiles/wind_charge")
            .copied()
        else {
            return;
        };
        // `EntityRenderState.ageInTicks`: the tick count plus the partial tick.
        let age = p.age as f32 + partial;
        let mut poses = horizon_client::mobs::anim::Poses::new(model);
        poses.yrot("wind_charge", -age * 16.0_f32.to_radians());
        poses.yrot("wind", age * 16.0_f32.to_radians());
        let base = glam::Mat4::from_translation(at)
            * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
        let start = out.len();
        horizon_client::mobs::render::draw_scrolled(
            model,
            base,
            &poses,
            [r.u0, r.v0, r.u1, r.v1],
            horizon_client::mobs::render::scroll_offset(
                age,
                horizon_client::mobs::render::WIND_CHARGE_SCROLL,
            ),
            0xFFFF_FFFF,
            light,
            0,
            out,
        );
        // `RenderTypes.breezeWind` has an `OitPipelineSet`.
        for vertex in &mut out[start..] {
            vertex.layer |= horizon_client::gfx::OIT_ENTITY;
        }
    }
}

/// Whether a guest is in the level, loaded, alive and within `reach` of `center` (feet).
fn wind_in_reach(
    hub: &horizon_client::lan::hub::Hub,
    g: &horizon_client::lan::guest::Guest,
    center: [f64; 3],
    reach: f64,
) -> bool {
    hub.here(g)
        && g.loaded
        && !g.dead
        && (0..3)
            .map(|k| (g.position[k] - center[k]).powi(2))
            .sum::<f64>()
            <= reach * reach
}

#[cfg(test)]
#[path = "tests/wind_charged_tests.rs"]
mod wind_charged_tests;

#[cfg(test)]
#[path = "tests/wind_dragon_tests.rs"]
mod wind_dragon_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The prepared vanilla data, read once: the block classes and their set
    /// types. Panics without it (this test is `#[ignore = "daily"]`).
    fn prepared() -> (
        &'static horizon_world::registry::BlockRegistry,
        &'static horizon_world::level::Behaviours,
    ) {
        static DATA: std::sync::OnceLock<(
            horizon_world::registry::BlockRegistry,
            horizon_world::level::Behaviours,
        )> = std::sync::OnceLock::new();
        let (registry, behaviours) = DATA.get_or_init(|| {
            let root = std::env::var_os("HORIZON_TEST_RESOURCES")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                        .join("../../.local/horizon-client/26.4.1")
                });
            assert!(
                root.join("block-behaviours.json").exists(),
                "missing prepared resources at {}",
                root.display()
            );
            let assets = horizon_client::assets::Assets::load(&root).expect("load assets");
            let registry = &assets.registry;
            let behaviours =
                horizon_world::level::Behaviours::load(registry, &root).expect("load behaviours");
            (assets.registry, behaviours)
        });
        (registry, behaviours)
    }

    /// A burst's block list is the block's class: a door or trapdoor asks its
    /// `BlockSetType.canOpenByWindCharge` (iron's is false, wood's and copper's
    /// true) and a fence gate, button, lever or bell always reacts. Vanilla
    /// asks the class, so a content block of one of those templates counts and
    /// a name that only ends in `_door` does not.
    #[test]
    #[ignore = "daily"]
    fn a_burst_acts_on_classes_and_the_set_types_wind_charge_flag() {
        let (registry, behaviours) = prepared();
        let triggers = |name: &str| {
            let state = registry
                .default_state(name)
                .unwrap_or_else(|| panic!("{name}"));
            super::triggers(behaviours.data(state))
        };
        assert!(triggers("minecraft:oak_door"));
        assert!(triggers("minecraft:copper_trapdoor"));
        assert!(!triggers("minecraft:iron_door"));
        assert!(!triggers("minecraft:iron_trapdoor"));
        assert!(triggers("minecraft:oak_fence_gate"));
        assert!(triggers("minecraft:stone_button"));
        assert!(triggers("minecraft:lever"));
        assert!(triggers("minecraft:bell"));
        assert!(!triggers("minecraft:stone"));
        // The flag itself: the same list by hand asks `canOpenByHand`.
        assert!(super::hand_operated(
            behaviours.data(registry.default_state("minecraft:oak_door").unwrap())
        ));
        assert!(!super::hand_operated(
            behaviours.data(registry.default_state("minecraft:iron_door").unwrap())
        ));
        for name in [
            "minecraft:cauldron",
            "minecraft:water_cauldron",
            "minecraft:lava_cauldron",
            "minecraft:powder_snow_cauldron",
        ] {
            assert!(super::hand_operated(
                behaviours.data(registry.default_state(name).unwrap())
            ));
        }
        // A cauldron is no burst target and a bell is no hand flip.
        assert!(!triggers("minecraft:water_cauldron"));
        assert!(!super::hand_operated(
            behaviours.data(registry.default_state("minecraft:bell").unwrap())
        ));
    }

    /// ServerLevel ticks entities in join order: an orb, falling block or TNT that
    /// joined before the charge has moved by the time the charge bursts, so the
    /// push belongs to its next tick; one that joined after has not.
    /// A TNT (join 10) summoned since the spawn packets waits for the late
    /// pass; an orb that joined after it (11) ticked in the early pass, so
    /// `done` is 11 when a charge (12) bursts. The TNT has not ticked: the
    /// push waits for its tick. An orb at 10 has.
    #[test]
    fn a_tnt_held_for_the_late_pass_has_not_ticked_whatever_done_says() {
        assert!(not_ticked_yet(true, true, 10, Some(11), 0));
        assert!(push_waits_for_tick(true, 10, Some(12)));
        assert!(
            !not_ticked_yet(true, false, 10, Some(11), 0),
            "an orb ticked"
        );
        assert!(
            !not_ticked_yet(true, true, 10, Some(11), 20),
            "announced: it ticked in the early pass"
        );
        assert!(not_ticked_yet(true, false, 12, Some(11), 0), "past done");
        assert!(!not_ticked_yet(false, true, 12, None, 0), "ticks before");
    }
    #[test]
    fn a_push_waits_only_for_late_ticking_kinds_that_joined_before_the_charge() {
        use crate::game::entity::Entity;
        assert!(push_waits_for_tick(true, 3, Some(7)));
        assert!(!push_waits_for_tick(true, 9, Some(7)), "joined after");
        assert!(!push_waits_for_tick(false, 3, Some(7)), "ticks before it");
        assert!(!push_waits_for_tick(true, 3, None), "not a charge's burst");
        let (tnt, _) = crate::game::tnt::PrimedTnt::new_with_uuid(1, Vec3::ZERO);
        assert!(Entity::ticks_after_projectiles(&tnt));
        let arrow = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        assert!(!Entity::ticks_after_projectiles(&arrow));
    }
    #[test]
    fn a_deflected_projectile_turns_around_at_half_speed() {
        let mut p = Projectile::new(ProjectileKind::Snowball, Vec3::ZERO, None);
        p.velocity = Vec3::new(2.0, -1.0, 0.0);
        reverse(&mut p);
        assert!((p.velocity.x + 1.0).abs() < 1e-9 && (p.velocity.y - 0.5).abs() < 1e-9);
        // Projectile.deflect sets needsSync on a turn, so ServerEntity sends it this tick.
        assert!(p.needs_sync, "the turn goes out at once");
        assert!((170.0..190.0).contains(&p.yaw));
        // A snowball is no AbstractHurtingProjectile: Projectile.onDeflection
        // is empty, so the power it carries is left as it was.
        assert_eq!(p.acceleration, 0.1);
    }

    #[test]
    fn a_breeze_deflect_halves_a_fireballs_power() {
        // Breeze.PROJECTILE_DEFLECTION: ProjectileDeflection.REVERSE at power
        // (1, 1, 1), then Projectile.deflect calls
        // AbstractHurtingProjectile.onDeflection(false), which halves
        // accelerationPower from 0.1 to 0.05 and so slows it down.
        let mut p = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(0.0, 64.0, 0.0),
            Some(Who::Mob(3)),
            [1.0, 0.0, 0.0],
        );
        assert_eq!(p.acceleration, 0.1);
        reverse(&mut p);
        assert!(p.needs_sync);
        assert_eq!(p.acceleration, 0.05);
        assert!((p.velocity.x + 0.05).abs() < 1e-12, "{:?}", p.velocity);
        // AbstractHurtingProjectile.addAdditionalSaveData saves that power,
        // so a deflected fireball comes back from a save as slow.
        let tag = crate::entity_nbt::fireball_to_nbt(&p, [1, 2, 3, 4], None, None)
            .expect("a fireball is saved");
        let back = crate::entity_nbt::fireball_from_nbt(&tag, None).expect("and loaded");
        assert_eq!(back.acceleration, 0.05);
        // The power a server sends with the turn is the halved one.
        assert_eq!(p.acceleration_power(), Some(0.05));
    }

    #[test]
    #[ignore = "daily"]
    fn wind_burst_plays_on_blocks_sound_source() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.audio.capture = Some(Vec::new());
            for (sound, breeze) in [
                ("minecraft:entity.wind_charge.wind_burst", false),
                ("minecraft:entity.breeze.wind_burst", true),
            ] {
                let src = Source {
                    sound,
                    breeze,
                    wind_charge: !breeze,
                    mob: breeze,
                    silent: false,
                    cause: BurstCause::default(),
                    ..Source::charge(breeze, false)
                };
                game.wind_burst([0.5, 65.0, 0.5], 1.2, 1.22, src).unwrap();
            }
            let captured = game.audio.capture.take().unwrap();
            assert_eq!(captured.len(), 2);
            for c in &captured {
                assert_eq!(
                    c.source,
                    mod_api::SoundSource::Blocks as usize,
                    "{} should play on Blocks",
                    c.event
                );
            }
        });
    }
}
