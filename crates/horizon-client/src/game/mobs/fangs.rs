//! Evoker fangs (`EvokerFangs`): rising out of the floor after a delay,
//! biting what stands on them for 6 damage, sinking back after 22 ticks.
use super::Game;
use horizon_client::mobs::{Part, Species, anim::Poses};
use horizon_client::particles::{ParticleOptions, ParticleType};
use horizon_core::geometry::Vec3;
use horizon_core::random::{EntityRandom, RandomSource};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct Fangs {
    /// Entity-owned registration metadata; content clones are detached.
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub(in crate::game) join: horizon_client::join_seq::JoinSeq,
    pub id: u32,
    pub pos: [f64; 3],
    pub yaw: f32,
    pub warmup: i32,
    pub life: i32,
    pub owner: u32,
    /// `EvokerFangs.owner` as an `EntityReference`: the owner's UUID,
    /// resolved against the loaded mobs only when the fangs bite (and
    /// written back on save), so an owner that loads after the fangs
    /// still counts. None: no owner was saved.
    pub owner_uuid: Option<[i32; 4]>,
    pub started: bool,
    /// `Entity.deltaMovement`, once a tick has read the loaded `Motion`.
    pub velocity: Option<Vec3>,
    /// `Entity.random`. The attack sound's pitch is its first draw.
    random: EntityRandom,
}

horizon_client::impl_joined!(Fangs);
horizon_mod_runtime::impl_attachment_lifetime!(Fangs);

/// `EvokerFangs.handleEntityEvent`: `nextFloat() * 0.2 + 0.85`.
pub(super) fn fang_attack_pitch(random: &mut impl RandomSource) -> f32 {
    random.next_float() * 0.2 + 0.85
}
/// One of the twelve `crit` particles `EvokerFangs.tick` spawns on a client
/// when `lifeTicks` hits 14. The box is 0.5 wide (`getBbWidth() * 0.5`).
pub(super) fn fang_crit(random: &mut impl RandomSource, pos: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let half = 0.5 * 0.5;
    let x = pos[0] + (random.next_double() * 2.0 - 1.0) * half;
    let y = pos[1] + 0.05 + random.next_double();
    let z = pos[2] + (random.next_double() * 2.0 - 1.0) * half;
    let xd = (random.next_double() * 2.0 - 1.0) * 0.3;
    let yd = 0.3 + random.next_double() * 0.3;
    let zd = (random.next_double() * 2.0 - 1.0) * 0.3;
    ([x, y + 1.0, z], [xd, yd, zd])
}
#[derive(Default)]
pub(super) struct FangState {
    pub list: horizon_client::join_seq::ResidentList<Fangs>,
    model: Option<Arc<Part>>,
}
impl FangState {
    pub(in crate::game) fn perf_count(&self) -> usize {
        self.list.len()
    }
}
impl Game<'_> {
    pub(super) fn add_fangs(&mut self, at: [f64; 3], yaw: f32, delay: i32, owner: u32) {
        self.next_entity += 1;
        self.insert_fangs(self.next_entity, at, yaw, delay, owner);
    }

    pub(super) fn insert_fangs(&mut self, id: u32, at: [f64; 3], yaw: f32, delay: i32, owner: u32) {
        if self.fangs.model.is_none() {
            self.fangs.model = self.entity_models.evoker_fangs.clone();
        }
        self.fangs.list.push(Fangs {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            pos: at,
            yaw,
            warmup: delay,
            life: 22,
            owner,
            owner_uuid: self
                .persist
                .uuids
                .get(&owner)
                .copied()
                .filter(|_| owner != 0),
            started: false,
            velocity: None,
            random: horizon_client::mobs::entity_random(id, Vec3::new(at[0], at[1], at[2])),
        });
    }
    /// A loaded fangs whose saved owner may not be in the level yet:
    /// `EvokerFangs.readAdditionalSaveData` keeps the `EntityReference`
    /// UUID and resolves it in `getOwner` at bite time, not at load.
    pub(super) fn insert_loaded_fangs(
        &mut self,
        id: u32,
        at: [f64; 3],
        yaw: f32,
        delay: i32,
        owner_uuid: Option<[i32; 4]>,
    ) {
        let owner = owner_uuid.and_then(|u| self.mob_by_uuid(u)).unwrap_or(0);
        self.insert_fangs(id, at, yaw, delay, owner);
        if let Some(i) = self.fangs.list.iter().position(|f| f.id == id) {
            self.fangs.list.update(i, |f| f.owner_uuid = owner_uuid);
        }
    }
    pub(super) fn fangs_to_nbt(&self, f: &Fangs, uuid: [i32; 4]) -> horizon_core::nbt::Tag {
        horizon_client::entity_nbt::evoker_fangs_to_nbt(
            Vec3::new(f.pos[0], f.pos[1], f.pos[2]),
            f.yaw,
            f.warmup,
            self.persist.uuids.get(&f.owner).copied().or(f.owner_uuid),
            uuid,
            self.persist.raw.get(&f.id),
            f.velocity,
        )
    }
    /// `EntityReference.read(input, "Owner")`: the saved owner UUID.
    pub(super) fn fangs_owner_uuid(tag: &horizon_core::nbt::Tag) -> Option<[i32; 4]> {
        match tag.get("Owner") {
            Some(horizon_core::nbt::Tag::IntArray(v)) => v.as_slice().try_into().ok(),
            _ => None,
        }
    }
    pub(super) fn loaded_fangs_owner(&self, tag: &horizon_core::nbt::Tag) -> u32 {
        Self::fangs_owner_uuid(tag)
            .and_then(|u| self.mob_by_uuid(u))
            .unwrap_or(0)
    }
    /// `EntityReference.getLivingEntity(owner, level)` at bite time.
    fn resolve_fangs_owner(&self, f: &mut Fangs) {
        if f.owner == 0
            && let Some(uuid) = f.owner_uuid
            && let Some(id) = self.mob_by_uuid(uuid)
        {
            f.owner = id;
        }
    }
    /// `EvokerFangs.handleEntityEvent`: only event 4 starts a client attack.
    /// `playLocalSound` at `nextFloat() * 0.2 + 0.85`. The fangs this client
    /// tracks carry no Silent flag, so the sound always plays.
    pub(super) fn remote_fangs_event(&mut self, id: u32, event: i8) {
        let sound = self
            .fangs
            .list
            .iter()
            .position(|f| f.id == id)
            .and_then(|i| {
                self.fangs.list.update(i, |f| {
                    if event != 4 {
                        return None;
                    }
                    f.started = true;
                    let pitch = fang_attack_pitch(&mut f.random);
                    Some((f.pos, pitch))
                })
            });
        if let Some((pos, pitch)) = sound {
            self.audio.play_unshared(
                "minecraft:entity.evoker_fangs.attack",
                Some(pos),
                1.0,
                pitch,
            );
        }
    }

    /// `EvokerFangs.tick`: clients only advance animation, never damage or discard.
    /// At life 14, twelve `crit` particles (`ATTACK_TRIGGER_TICKS`).
    pub(super) fn tick_remote_fangs(&mut self) {
        let mut bursts = Vec::new();
        self.fangs.list.for_each_mut(|f| {
            if f.started {
                f.life -= 1;
                if f.life == 14 {
                    let mut crits = Vec::with_capacity(12);
                    for _ in 0..12 {
                        crits.push(fang_crit(&mut f.random, f.pos));
                    }
                    bursts.push(crits);
                }
            }
        });
        let crit = ParticleOptions::simple(ParticleType::Crit);
        for crits in bursts {
            for (at, velocity) in crits {
                self.particles.add(&crit, at, velocity);
            }
        }
    }

    /// `EvokerFangs.tick`.
    pub(super) fn tick_fangs(&mut self) {
        horizon_threads::work::clear_work();
        let mut list = self.fangs.list.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        list.retain_mut(|f| {
            if !ticking(f.pos[0].floor() as i32, f.pos[2].floor() as i32) {
                return true;
            }
            // Entity.baseTick: the loaded PortalCooldown and a burning fang's
            // loaded Fire count down.
            if let Some(raw) = self.persist.raw.get_mut(&f.id) {
                horizon_client::entity_nbt::count_down_portal_cooldown(raw);
                horizon_client::entity_nbt::count_down_fire(raw);
            }
            // `EvokerFangs.tick` -> `Entity.baseTick` -> `updateFluidInteraction`:
            // a current pushes the fangs (they are pushed by fluid).
            let mut velocity = f.velocity.unwrap_or_else(|| {
                self.persist
                    .raw
                    .get(&f.id)
                    .map_or(Vec3::ZERO, horizon_client::entity_nbt::loaded_motion)
            });
            let (x, y, z) = (f.pos[0], f.pos[1], f.pos[2]);
            let half = 0.25;
            let bounds = horizon_core::geometry::Aabb::new(
                Vec3::new(x - half, y, z - half),
                Vec3::new(x + half, y + f64::from(0.8_f32), z + half),
            );
            horizon_client::entities::update_entity_fluids(
                bounds,
                Vec3::new(x, y, z),
                y + f64::from(0.8_f32 * 0.85_f32),
                &mut velocity,
                &self.world,
                &self.res.motion().fluids,
                &self.loop_context,
            );
            f.velocity = Some(velocity);
            f.warmup = f.warmup.wrapping_sub(1);
            if f.warmup >= 0 {
                return true;
            }
            if f.warmup == -8 {
                self.fangs_bite(f);
            }
            if !f.started {
                f.started = true;
                self.lan_entity_event(f.id as i32, 4, f.pos);
                let pitch = fang_attack_pitch(&mut f.random);
                self.audio.play_unshared(
                    "minecraft:entity.evoker_fangs.attack",
                    Some(f.pos),
                    1.0,
                    pitch,
                );
            }
            f.life -= 1;
            f.life >= 0
        });
        self.fangs
            .list
            .restore(list, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
    }
    /// `dealDamageTo` everything alive in the fangs' box (0.5 x 0.8,
    /// inflated 0.2 sideways) but the evoker's allies.
    fn fangs_bite(&mut self, f: &mut Fangs) {
        self.resolve_fangs_owner(f);
        let half = 0.25 + 0.2;
        let lo = Vec3::new(f.pos[0] - half, f.pos[1], f.pos[2] - half);
        let hi = Vec3::new(f.pos[0] + half, f.pos[1] + 0.8, f.pos[2] + half);
        let b = horizon_core::geometry::Aabb::new(lo, hi);
        // Every player in the box, the server's players too.
        let pos = f.pos;
        // `EvokerFangs.dealDamageTo`: indirectMagic(fangs, owner) while the
        // owner lives, plain magic (nobody to name) once it is gone.
        let owner = self
            .mobs
            .iter()
            .any(|m| m.id == f.owner && m.alive())
            .then_some(f.owner);
        let bite = move |g: &mut Self| {
            if let Some(p) = g.player_view()
                && p.alive
                && p.bounds.intersects(b)
            {
                let kind = match owner {
                    Some(_) => "minecraft:indirect_magic",
                    None => "minecraft:magic",
                };
                // EvokerFangs.dealDamageTo runs doPostAttackEffects.
                g.combat.post_attack = true;
                g.mob_hits_player_caused(6.0, pos, kind, owner);
            }
        };
        bite(self);
        self.each_guest_hit(bite);
        // `Entity.isAlliedTo`: the owner's or the target's
        // `considersEntityAsAlly`, teams included.
        let teams = self.mob_teams();
        let illagers: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| is_illager(m.species()))
            .map(|m| m.id)
            .collect();
        // A missing owner hurts everyone (`currentOwner == null`).
        let owner_known = illagers.contains(&f.owner);
        let team_of = |id: u32| teams.of(horizon_client::mobs::Who::Mob(id));
        let allies: Vec<u32> = if owner_known {
            self.mobs
                .iter()
                .filter(|m| {
                    let other = Party {
                        illager: is_illager(m.species()),
                        team: team_of(m.id),
                    };
                    let root = (m.species() == Species::Vex)
                        .then_some(m.extra.counter2 as u32)
                        .filter(|r| illagers.contains(r))
                        .map(|r| {
                            (
                                r == f.owner,
                                Party {
                                    illager: true,
                                    team: team_of(r),
                                },
                            )
                        });
                    let owner = Party {
                        illager: true,
                        team: team_of(f.owner),
                    };
                    fangs_allied(owner, other, root)
                })
                .map(|m| m.id)
                .collect()
        } else {
            Vec::new()
        };
        let attack = horizon_client::health::Attack {
            attacker: owner.unwrap_or_default() as i32,
            direct: owner.map(|_| f.id as i32),
            position: owner.map(|_| pos),
            ..Default::default()
        };
        for index in 0..self.mobs.len() {
            let m = &mut self.mobs[index];
            let id = m.id;
            if id != f.owner && !allies.contains(&id) && m.alive() && m.bounds().intersects(b) {
                let hurt = m.damage(
                    crate::game::entity::damage_level_of!(self, &attack),
                    6.0,
                    horizon_client::mobs::Damage {
                        kind: if owner.is_some() {
                            horizon_client::mobs::DamageKind::IndirectMagic
                        } else {
                            horizon_client::mobs::DamageKind::Magic
                        },
                        attacker: owner.map(horizon_client::mobs::Who::Mob),
                        from: Some(f.pos),
                        attacker_species: None,
                        // `indirectMagic(fangs, owner)`: the fangs are the
                        // direct entity with or without an owner.
                        direct: true,
                        direct_on_fire: false,
                    },
                );
                self.settle_creaking_hurt(id);
                if hurt && owner.is_some() {
                    self.mob_post_attack(
                        id,
                        owner.map(horizon_client::mobs::Who::Mob),
                        Some("minecraft:evoker_fangs"),
                        Some("minecraft:indirect_magic"),
                    );
                }
            }
        }
    }
    /// `EvokerFangsRenderer`: the jaws snapping up and closing.
    pub(super) fn fangs_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Fangs, &mut Vec<horizon_client_render::render_geometry::Vertex>) + '_ {
        let sprite = self
            .gui
            .atlas
            .sprites
            .get("entity/illager/evoker_fangs")
            .copied();
        let partial = alpha as f32;
        let mut poses = Poses::pooled();
        move |f, out| {
            let (Some(model), Some(r)) = (self.fangs.model.as_ref(), sprite) else {
                return;
            };
            if !f.started {
                return;
            }
            // getAnimationProgress.
            let i = f.life - 2;
            let bite = if i <= 0 {
                1.0
            } else {
                1.0 - (i as f32 - partial) / 20.0
            };
            if bite == 0.0 {
                return;
            }
            poses.reset(model);
            let amount = (bite * 2.0).min(1.0);
            let amount = 1.0 - amount * amount * amount;
            let pi = std::f32::consts::PI;
            p_zrot(&mut poses, "upper_jaw", pi - amount * 0.35 * pi);
            p_zrot(&mut poses, "lower_jaw", pi + amount * 0.35 * pi);
            poses.get("base")[1] -= (bite + (bite * 2.7).sin()) * 7.2;
            let pre = if bite > 0.9 { (1.0 - bite) / 0.1 } else { 1.0 };
            let root = poses.get("root");
            root[1] = 24.0 - 20.0 * pre;
            root[6] = pre;
            root[7] = pre;
            root[8] = pre;
            let light = self.world.light(
                f.pos[0].floor() as i32,
                f.pos[1].floor() as i32,
                f.pos[2].floor() as i32,
            );
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let base =
                glam::Mat4::from_translation((glam::DVec3::from_array(f.pos) - camera).as_vec3())
                    * glam::Mat4::from_rotation_y((90.0 - f.yaw).to_radians())
                    * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0))
                    * glam::Mat4::from_translation(glam::Vec3::new(0.0, -1.501, 0.0));
            horizon_client::mobs::render::draw(
                model,
                base,
                &poses,
                [r.u0, r.v0, r.u1, r.v1],
                0xFFFF_FFFF,
                packed,
                0,
                out,
            );
        }
    }
}
/// `EntityTypeTags.ILLAGER` members, the types of `ILLAGER_FRIENDS`.
fn is_illager(s: Species) -> bool {
    matches!(
        s,
        Species::Evoker | Species::Illusioner | Species::Pillager | Species::Vindicator
    )
}
/// One side of an ally check: whether it is an illager and its team.
#[derive(Clone, Copy)]
struct Party<'a> {
    illager: bool,
    team: Option<&'a horizon_client::scoreboard::Team>,
}
/// `AbstractIllager.considersEntityAsAlly(other)`: the base rule (the teams
/// are allied), or an illager friend while both have no team.
fn illager_considers(me: Party, other: Party) -> bool {
    horizon_client::scoreboard::teams_allied(me.team, other.team)
        || other.illager && me.team.is_none() && other.team.is_none()
}
/// `owner.isAlliedTo(other)` for an evoker owner: `Evoker.considersEntityAsAlly`
/// either way round. `vex_root` is the root owner of a vex target (whether it
/// is the owner itself, and its party); the owner treats such a vex as an ally
/// when its root owner is.
fn fangs_allied(owner: Party, other: Party, vex_root: Option<(bool, Party)>) -> bool {
    illager_considers(owner, other)
        || other.illager && illager_considers(other, owner)
        || !other.illager && horizon_client::scoreboard::teams_allied(other.team, owner.team)
        || vex_root.is_some_and(|(is_owner, root)| is_owner || illager_considers(owner, root))
}
fn p_zrot(p: &mut Poses, part: &str, v: f32) {
    p.zrot(part, v);
}
#[cfg(test)]
mod tests {
    use super::{Party, fang_attack_pitch, fang_crit, fangs_allied};
    use horizon_core::random::LegacyRandom;

    #[test]
    #[ignore = "daily"]
    fn taken_fangs_tick_keeps_survivors_before_both_spawns() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.fangs.list.clear();
            game.add_fangs([0.0, 80.0, 0.0], 0.0, 30, 0);
            game.add_fangs([1.0, 80.0, 0.0], 0.0, 30, 0);
            let first = game.fangs.list[0].id;
            let second = game.fangs.list[1].id;
            let next = game.next_entity;
            super::super::entity::taken_pass_tests::with_spawn(
                |game| {
                    assert!(game.fangs.list.is_empty());
                    game.add_fangs([2.0, 80.0, 0.0], 0.0, 40, 0);
                    game.add_fangs([3.0, 80.0, 0.0], 0.0, 50, 0);
                },
                || game.tick_fangs(),
            );
            assert_eq!(
                game.fangs
                    .list
                    .iter()
                    .map(|f| (f.id, f.warmup))
                    .collect::<Vec<_>>(),
                [(first, 29), (second, 29), (next + 1, 40), (next + 2, 50)]
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_fangs_owner_resolves_at_bite_time_not_at_load() {
        crate::game::native_entity_refs::tests::with_game(|game| {
            use horizon_client::mobs::Mob;
            use horizon_core::geometry::Vec3;
            let owner_uuid = [9, 8, 7, 6];
            // The fangs load before their evoker: the owner id is 0, the
            // saved UUID is kept for the bite and for the next save.
            game.insert_loaded_fangs(50, [0.0, 80.0, 0.0], 0.0, -7, Some(owner_uuid));
            {
                let f = &game.fangs.list[0];
                assert_eq!(f.owner, 0);
                let tag = game.fangs_to_nbt(f, [1, 2, 3, 4]);
                assert_eq!(
                    tag.get("Owner"),
                    Some(&horizon_core::nbt::Tag::IntArray(owner_uuid.to_vec())),
                    "the unresolved owner survives a save"
                );
            }
            let evoker = game
                .res
                .mob_types()
                .get("minecraft:evoker")
                .unwrap()
                .clone();
            let vindicator = game
                .res
                .mob_types()
                .get("minecraft:vindicator")
                .unwrap()
                .clone();
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.persist.uuids.insert(51, owner_uuid);
            game.mobs
                .push(Mob::new(51, evoker, Vec3::new(5.0, 80.0, 0.0), 0.0));
            game.mobs
                .push(Mob::new(52, vindicator, Vec3::new(0.0, 80.0, 0.0), 0.0));
            game.mobs
                .push(Mob::new(53, pig, Vec3::new(0.2, 80.0, 0.0), 0.0));
            let ally_health = game.mobs[1].health;
            let pig_health = game.mobs[2].health;
            game.tick_fangs();
            assert_eq!(game.fangs.list[0].owner, 51, "resolved at the bite");
            assert_eq!(
                game.mobs[1].health, ally_health,
                "the owner's illager ally is not bitten"
            );
            assert!(
                game.mobs[2].health < pig_health,
                "everything else in the box takes the 6 damage"
            );
        });
    }

    #[test]
    fn fang_attack_pitch_matches_the_vanilla_span() {
        // Java Random seed 1, first nextFloat() * 0.2 + 0.85, in f32.
        let mut random = LegacyRandom::new(1);
        let pitch = fang_attack_pitch(&mut random);
        assert!((pitch - 0.996_175_65).abs() < 1.0e-6, "{pitch}");
        assert!((0.85..1.05).contains(&pitch));
    }

    #[test]
    fn fang_crit_sits_above_the_jaws() {
        // Java Random seed 1, the first crit of the twelve. The y is
        // getY() + 0.05 + nextDouble(), then addParticle adds 1.
        let mut random = LegacyRandom::new(1);
        let (at, velocity) = fang_crit(&mut random, [2.0, 70.0, -4.0]);
        let expected_at = [
            2.115_439_095_351_645_5,
            71.460_080_811_492_2,
            -4.146_142_579_345_142,
        ];
        let expected_velocity = [
            -0.100_369_766_424_293_3,
            0.590_326_772_827_236_1,
            -0.296_329_690_640_543_2,
        ];
        for i in 0..3 {
            assert!((at[i] - expected_at[i]).abs() < 1.0e-12, "{at:?}");
            assert!(
                (velocity[i] - expected_velocity[i]).abs() < 1.0e-12,
                "{velocity:?}"
            );
        }
    }

    fn party(illager: bool, team: Option<&horizon_client::scoreboard::Team>) -> Party<'_> {
        Party { illager, team }
    }

    #[test]
    fn fangs_allies_follow_teams_and_the_illager_tag() {
        let mut board = horizon_client::scoreboard::Scoreboard::default();
        board.add_team("red");
        board.add_team("blue");
        let red = board.team("red").unwrap();
        let blue = board.team("blue").unwrap();
        let evoker = |t| party(true, t);
        // Teamless illagers are friends.
        assert!(fangs_allied(evoker(None), party(true, None), None));
        // Different teams: the illager tag no longer applies.
        assert!(!fangs_allied(
            evoker(Some(red)),
            party(true, Some(blue)),
            None
        ));
        // One side with a team: still not allied.
        assert!(!fangs_allied(evoker(Some(red)), party(true, None), None));
        // The same team allies a non-illager mob.
        assert!(fangs_allied(
            evoker(Some(red)),
            party(false, Some(red)),
            None
        ));
        assert!(!fangs_allied(evoker(None), party(false, None), None));
        // A vex follows its root owner.
        assert!(fangs_allied(
            evoker(None),
            party(false, None),
            Some((true, evoker(None)))
        ));
        assert!(!fangs_allied(
            evoker(Some(red)),
            party(false, None),
            Some((false, party(true, Some(blue))))
        ));
    }
}
