//! A player's blow at a ghast's fireball or a wind charge
//! (`#minecraft:redirectable_projectile`): `Player.attack` turns it with
//! `ProjectileDeflection.AIM_DEFLECT` instead of hurting anything. It flies on
//! along the player's view and is the player's now (`Projectile.deflect`
//! sets the owner), so a ghast it meets dies of it (`Ghast.isReflectedFireball`).
use super::{Game, ray_box};
use horizon_client::{
    mobs::Who,
    projectiles::{Projectile, ProjectileKind, Turn},
};
use horizon_core::geometry::{Aabb, Vec3};
use horizon_protocol::packets::configuration::UpdateTags;
use std::collections::HashSet;

/// `Projectile.getPickRadius`: a pickable projectile is found a block round
/// its box.
const PICK_RADIUS: f64 = 1.0;

/// `#minecraft:redirectable_projectile` (`EntityTypeTags.REDIRECTABLE_PROJECTILE`):
/// vanilla holds a ghast's fireball and both wind charges, and a data pack's
/// tag file decides membership. Every path that asks (a blow, a pickable
/// hitbox, targeting, a blast's owner change, a guest's attack check) reads
/// it through the helpers here, so a pack edit reaches them all.
pub(super) const REDIRECTABLE_TAG: &str = "minecraft:redirectable_projectile";

/// `Projectile.isPickable`'s tag test over the tag's member type names, with
/// the stuck check: a stuck projectile is no target.
pub(super) fn redirectable_in(p: &Projectile, members: &HashSet<String>) -> bool {
    !p.stuck && members.contains(p.entity_type())
}

/// A projectile a player's blow reaches over member type names: a redirectable
/// one, or a shulker bullet (`isPickable` and `isAttackable`). The game path
/// is [`Game::attackable_projectile`]; this form is for tests over a tag set.
#[cfg(test)]
pub(super) fn attackable_in(p: &Projectile, members: &HashSet<String>) -> bool {
    redirectable_in(p, members)
        || (!p.stuck && matches!(p.kind, ProjectileKind::ShulkerBullet { .. }))
}

/// The entity-type ids `#minecraft:redirectable_projectile` carries in a sent
/// `UpdateTags`, when the packet sent the tag at all.
pub(super) fn sent_redirectable_ids(tags: &UpdateTags) -> Option<&[i32]> {
    tags.registries
        .iter()
        .find(|r| r.registry == "minecraft:entity_type")
        .and_then(|r| r.tags.iter().find(|t| t.name == REDIRECTABLE_TAG))
        .map(|t| t.ids.as_slice())
}

/// Whether `type_id` is in the sent `#minecraft:redirectable_projectile`:
/// `None` when the tag was not sent or the type is not in the sent registry,
/// so no player is judged over data the server does not have.
pub(super) fn redirectable_in_sent(tags: &UpdateTags, type_id: Option<i32>) -> Option<bool> {
    let ids = sent_redirectable_ids(tags)?;
    let type_id = type_id?;
    Some(ids.contains(&type_id))
}

/// `Projectile.onRedirectProjectile`: another projectile hit `p`, which turns
/// with `deflect(AIM_DEFLECT, hitter's owner, hitter's owner, true, 1.0)`.
/// It flies along the owner's look (`Entity.getLookAngle`; unchanged when the
/// owner is gone), is that owner's now, and its acceleration power is back
/// to 0.1 (`AbstractHurtingProjectile.onDeflection` by an attack). A wind
/// charge in its first five ticks refuses (`WindCharge.deflect`): false, and
/// nothing changes.
pub(super) fn aim_deflect(
    p: &mut Projectile,
    look: Option<Vec3>,
    owner: Option<Who>,
    owner_uuid: Option<[i32; 4]>,
    guest: Option<u32>,
) -> bool {
    p.deflect(
        Turn::Direction(look),
        [1.0; 3],
        (owner, owner_uuid, guest),
        true,
    )
}

/// `Projectile.getPickRadius`: 1 when the projectile is pickable, else 0.
/// Pickable here are the `#minecraft:redirectable_projectile` kinds and the
/// shulker bullet (`ShulkerBullet.isPickable` unconditionally, no
/// `getPickRadius` override), so every kind this helper is asked about has 1.
fn pick_radius(_p: &Projectile) -> f64 {
    PICK_RADIUS
}

/// Its box for the crosshair: the entity's (a fireball 1 x 1, a wind charge or a
/// shulker bullet 0.3125, a wind charge's 0.15 below its feet) grown by the pick
/// radius (`Projectile.getPickRadius`: 1 for a pickable projectile).
pub(in crate::game) fn pick_box(p: &Projectile) -> Aabb {
    let radius = pick_radius(p);
    p.bounds().inflate(Vec3::new(radius, radius, radius))
}

impl Game<'_> {
    /// `EntityType.is(EntityTypeTags.REDIRECTABLE_PROJECTILE)` by type name:
    /// the tag this world plays with. A LAN host answers from the tags it
    /// sends its guests; a remote client from the tags its server sent
    /// (installed in `server_items`); otherwise the world's data packs' tags
    /// over the game's own (`entity_type_tags`).
    pub(in crate::game) fn is_redirectable_type(&self, type_name: &str) -> bool {
        if let Some(host) = &self.lan {
            let sync = host.hub.lan.shared.sync();
            if let Some(in_tag) =
                redirectable_in_sent(&sync.tags, sync.id("minecraft:entity_type", type_name))
            {
                return in_tag;
            }
        }
        if let Some(items) = &self.server_items {
            return items.entity_type_in_tag(REDIRECTABLE_TAG, type_name);
        }
        self.entity_type_tags()
            .get(REDIRECTABLE_TAG)
            .is_some_and(|members| members.contains(type_name))
    }

    /// `AbstractArrow.isAttackable` as a LAN host judges a guest's attack on
    /// a projectile of a type that only this test names (an arrow, a spectral
    /// arrow, a trident): refused only when the tags this host sent put the
    /// type outside `#minecraft:redirectable_projectile`. Tag data the host
    /// never sent, or a type its registry does not know, never refuses.
    pub(in crate::game) fn guest_arrow_refused(&self, type_name: &str) -> bool {
        let Some(host) = &self.lan else {
            return false;
        };
        let sync = host.hub.lan.shared.sync();
        redirectable_in_sent(&sync.tags, sync.id("minecraft:entity_type", type_name)) == Some(false)
    }

    /// The member type names of `#minecraft:redirectable_projectile` in this
    /// world, resolved once for a pass over every projectile (the same tag
    /// [`Self::is_redirectable_type`] answers from, by name).
    pub(in crate::game) fn redirectable_types(&self) -> HashSet<String> {
        if let Some(host) = &self.lan {
            let sync = host.hub.lan.shared.sync();
            if let Some(ids) = sent_redirectable_ids(&sync.tags) {
                return ids
                    .iter()
                    .filter_map(|&id| {
                        sync.builtin
                            .get("minecraft:entity_type")
                            .and_then(|ids| ids.name(id))
                            .or_else(|| sync.dynamic.name("minecraft:entity_type", id))
                    })
                    .map(str::to_owned)
                    .collect();
            }
        }
        if let Some(items) = &self.server_items {
            return items
                .entity_type_tags
                .get(REDIRECTABLE_TAG)
                .cloned()
                .unwrap_or_default();
        }
        self.entity_type_tags()
            .get(REDIRECTABLE_TAG)
            .cloned()
            .unwrap_or_default()
    }

    /// `Projectile.isPickable`'s tag test with the stuck check: a stuck
    /// projectile is no target.
    pub(in crate::game) fn redirectable_projectile(&self, p: &Projectile) -> bool {
        !p.stuck && self.is_redirectable_type(p.entity_type())
    }

    /// A projectile a player's blow reaches: a redirectable one, or a shulker
    /// bullet, which `ShulkerBullet.hurtServer` pops.
    pub(in crate::game) fn attackable_projectile(&self, p: &Projectile) -> bool {
        self.redirectable_projectile(p)
            || (!p.stuck && matches!(p.kind, ProjectileKind::ShulkerBullet { .. }))
    }

    /// The redirectable projectile under the crosshair within the attack
    /// reach, and how far along the view it is.
    pub(super) fn redirectable_hit(&self) -> Option<(usize, f64)> {
        let (eye, dir) = self.aim()?;
        let reach: f64 = self.entity_interaction_range();
        let in_chain = self.camera_chain();
        self.creatures
            .projectiles
            .iter()
            .enumerate()
            .filter(|(_, p)| self.attackable_projectile(p) && !in_chain(p.id))
            .filter_map(|(i, p)| {
                let radius = pick_radius(p);
                let bounds = self
                    .client_projectile_bounds(p)
                    .inflate(Vec3::new(radius, radius, radius));
                ray_box(eye, dir, reach, bounds).map(|t| (i, t))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// `Player.attack` on a redirectable projectile nearer than any mob or
    /// block in view: `AIM_DEFLECT` (its movement the unit view vector), the
    /// player its owner, its acceleration power back to 0.1
    /// (`onDeflection` by an attack), and the no-damage sound. True when a
    /// projectile was turned.
    pub(super) fn attack_redirectable(&mut self) -> bool {
        let Some((i, t)) = self.redirectable_hit() else {
            return false;
        };
        if self.mob_hit().is_some_and(|(_, d, _)| d < t) {
            return false;
        }
        if let (Some(hit), Some(eye)) = (self.pick_unfiltered(), self.eye_position()) {
            let d = (0..3)
                .map(|a| (hit.point[a] - eye[a]).powi(2))
                .sum::<f64>()
                .sqrt();
            if d < t {
                return false;
            }
        }
        if matches!(
            self.creatures.projectiles[i].kind,
            ProjectileKind::ShulkerBullet { .. }
        ) {
            self.hit_shulker_bullet(i);
        } else {
            self.deflect(i);
        }
        true
    }

    /// `ShulkerBullet.hurtServer` from a player's blow: the hurt sound, fifteen crit
    /// particles (`sendParticles`, spread 0.2) and `destroy`. The blow is
    /// `Player.attack` on a target that is not a mob: its sounds, then the swing.
    /// A blow with neither base nor enchantment damage (a bare hand under
    /// Weakness) skips `hurtOrSimulate`: the bullet stays and nothing plays.
    pub(super) fn hit_shulker_bullet(&mut self, i: usize) {
        let ((_, _, _, magic), admitted) = self.melee_damage_with_admission(
            "minecraft:shulker_bullet",
            false,
            Some(self.creatures.projectiles[i].id),
        );
        if !admitted {
            self.reset_attack_strength();
            self.swing_arm();
            return;
        }
        let sweep = self.sweep_before_hit("minecraft:shulker_bullet", false);
        let p = self.remove_projectile_at(i);
        let at = [p.position.x, p.position.y, p.position.z];
        self.audio
            .play("minecraft:entity.shulker_bullet.hurt", Some(at), 1.0, 1.0);
        if let Some(ty) = horizon_client::particles::ParticleType::from_name("crit") {
            let options = horizon_client::particles::ParticleOptions::simple(ty);
            self.particles
                .send_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15);
            self.lan_level_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15, None);
        }
        self.shulker_bullet_destroyed(&p);
        self.vehicle_attack_sounds(p.aabb(), sweep, magic.then_some(p.id as i32));
        self.set_player_hurt_target(None);
        self.reset_attack_strength();
        self.swing_arm();
    }

    /// `ShulkerBullet.destroy`, after the bullet is discarded:
    /// `gameEvent(ENTITY_DAMAGE, position(), Context.of(this))`, for every
    /// bullet that hits an entity or a block (`onHit`) and every bullet a
    /// blow knocks down (`hurtServer`).
    pub(in crate::game) fn shulker_bullet_destroyed(&mut self, p: &Projectile) {
        let at = [p.position.x, p.position.y, p.position.z];
        self.projectile_source_event("minecraft:entity_damage", p.id, p.owner, at);
    }

    /// `Player.canInteractWithEntity(box, 3.0)` as the server checks an
    /// attack packet: the projectile's box within the reach plus 3 of the eyes.
    pub(super) fn within_interaction_range(&self, i: usize) -> bool {
        let (Some(eye), Some(p)) = (self.eye_position(), self.creatures.projectiles.get(i)) else {
            return false;
        };
        let b = pick_box(p);
        let (lo, hi) = (b.min_position(), b.max_position());
        let r = pick_radius(&self.creatures.projectiles[i]);
        let (lo, hi) = (
            [lo.x + r, lo.y + r, lo.z + r],
            [hi.x - r, hi.y - r, hi.z - r],
        );
        let d2 = horizon_client::lan::guest::eye_to_box_distance_squared(eye, lo, hi);
        let range = self.entity_interaction_range() + 3.0;
        d2 < range * range
    }

    /// `Entity.getLookAngle` of a projectile's owner: the host, the guest who
    /// threw it, or a mob; none when the owner is not here.
    pub(super) fn owner_look(&self, owner: Option<Who>, guest: Option<u32>) -> Option<Vec3> {
        let (pitch, yaw) = match (owner?, guest) {
            (Who::Player, Some(conn)) => {
                let lan = self.lan.as_ref()?;
                let g = lan.hub.guests.iter().find(|g| g.conn == conn)?;
                (g.pitch, g.yaw)
            }
            (Who::Player, None) => {
                self.player.as_ref()?;
                (self.pitch, self.yaw)
            }
            (Who::Mob(id), _) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                (m.head_pitch, m.yaw)
            }
        };
        Some(horizon_world::view_direction::view_vector(pitch, yaw))
    }

    /// `Player.attack` on a redirectable projectile: `onAttack` resets the
    /// attack strength, then `Projectile.deflect(AIM_DEFLECT, player, player,
    /// true)`. When the projectile refuses (a wind charge in its first five
    /// ticks) the blow goes on as an ordinary attack, which a projectile does
    /// not take: `hurtOrSimulate` fails and `PLAYER_ATTACK_NODAMAGE` plays,
    /// the same sound. Either way the swing follows. True when it turned.
    pub(super) fn deflect(&mut self, i: usize) -> bool {
        self.reset_attack_strength();
        let turned = self.turn_projectile(i);
        self.swing_arm();
        let from = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        self.audio
            .play("minecraft:entity.player.attack.nodamage", from, 1.0, 1.0);
        turned
    }

    /// `ProjectileDeflection.AIM_DEFLECT`: the view as the new movement, the player as
    /// owner. False, and nothing changes, when the projectile refuses.
    pub(super) fn turn_projectile(&mut self, i: usize) -> bool {
        let look = horizon_world::view_direction::view_vector(self.pitch, self.yaw);
        let (guest, owner_uuid) = (self.lan_acting, Some(self.acting_player_uuid()));
        self.creatures.projectiles.update(i, |p| {
            // AIM_DEFLECT sets velocity only. The next projectile tick turns
            // from the old angles, not from an already snapped rotation.
            if !aim_deflect(p, Some(look), Some(Who::Player), owner_uuid, guest) {
                return false;
            }
            // Not into the one who turned it on its way out.
            p.left_owner = false;
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    /// Membership comes from the tag, not the kind: vanilla's tag holds a
    /// ghast's fireball and both wind charges; a pack that adds an arrow and
    /// drops the wind charges makes the arrow deflectable and a wind charge
    /// not, and a stuck member is still no target.
    #[test]
    fn redirectable_answers_to_the_tag_not_the_kind() {
        let at = Vec3::new(0.0, 64.0, 0.0);
        let large = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            at,
            None,
            [1.0, 0.0, 0.0],
        );
        let small = Projectile::fireball(ProjectileKind::SmallFireball, at, None, [1.0, 0.0, 0.0]);
        let vanilla = members(&[
            "minecraft:fireball",
            "minecraft:wind_charge",
            "minecraft:breeze_wind_charge",
        ]);
        assert!(redirectable_in(&large, &vanilla));
        assert!(!redirectable_in(&small, &vanilla));

        let arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            at,
            None,
        );
        let wind = Projectile::new(ProjectileKind::WindCharge, at, None);
        let packed = members(&["minecraft:arrow", "minecraft:fireball"]);
        assert!(redirectable_in(&arrow, &packed), "the pack added the arrow");
        assert!(
            !redirectable_in(&wind, &packed),
            "the pack dropped the wind charge"
        );
        let mut stuck_arrow = arrow.clone();
        stuck_arrow.stuck = true;
        assert!(
            !redirectable_in(&stuck_arrow, &packed),
            "stuck is no target"
        );

        // A spectral arrow is its own entity type, not an arrow's: the tag
        // is asked by entity type, so each answers independently.
        let spectral = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: Some(("minecraft:glowing", 200)),
            },
            at,
            None,
        );
        assert_eq!(spectral.entity_type(), "minecraft:spectral_arrow");
        assert!(
            !redirectable_in(&spectral, &packed),
            "an arrow in the tag does not carry a spectral arrow"
        );
        assert!(redirectable_in(
            &spectral,
            &members(&["minecraft:spectral_arrow"])
        ));
        assert!(
            !redirectable_in(&arrow, &members(&["minecraft:spectral_arrow"])),
            "nor the other way round"
        );

        // A shulker bullet takes a blow whatever the tag holds, and is
        // pickable with a pick radius of 1 round its box like the redirectable
        // projectiles; a small fireball takes none.
        let bullet = Projectile::new(
            ProjectileKind::ShulkerBullet {
                target: Some(Who::Player),
                dir: None,
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            },
            at,
            None,
        );
        assert!(attackable_in(&bullet, &packed) && !redirectable_in(&bullet, &packed));
        assert!(!attackable_in(&small, &packed));
        let b = pick_box(&bullet);
        assert_eq!(b.max_position().y, 65.3125);
        // The pick box: a block round the fireball's 1 x 1 box.
        let b = pick_box(&large);
        assert_eq!(b.min_position().x, -1.5);
        assert_eq!(b.max_position().y, 66.0);
    }

    /// A wind charge past its first five ticks (`noDeflectTicks` run out).
    fn wind_charge() -> Projectile {
        let mut p = Projectile::new(
            ProjectileKind::WindCharge,
            Vec3::new(0.0, 70.0, 0.0),
            Some(Who::Mob(7)),
        );
        p.velocity = Vec3::new(0.0, 1.5, 0.0);
        // Past `WindCharge.noDeflectTicks`.
        p.no_deflect_ticks = 0;
        p
    }

    #[test]
    #[ignore = "daily"]
    fn a_player_redirect_sets_the_table_velocity_without_snapping_rotation() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        let mut p = wind_charge();
        (p.yaw, p.pitch) = (70.0, -30.0);
        game.creatures.projectiles.push(p);
        (game.yaw, game.pitch) = (37.42, -16.72);
        assert!(game.turn_projectile(0));
        let p = &game.creatures.projectiles[0];
        assert_eq!((p.yaw, p.pitch), (70.0, -30.0));
        assert_eq!(
            p.velocity,
            Vec3::new(-0.5819516777992249, 0.28771474957466125, 0.7606263756752014)
        );
    }

    #[test]
    fn a_new_wind_charge_refuses_a_redirect_for_five_ticks() {
        let mut p = wind_charge();
        p.no_deflect_ticks = 5;
        let look = Vec3::new(0.0, -1.0, 0.0);
        assert!(!aim_deflect(
            &mut p,
            Some(look),
            Some(Who::Player),
            None,
            None
        ));
        assert_eq!(p.velocity, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!(p.owner, Some(Who::Mob(7)));
        assert!(!p.needs_sync);
        p.no_deflect_ticks = 0;
        assert!(aim_deflect(
            &mut p,
            Some(look),
            Some(Who::Player),
            None,
            None
        ));
        assert_eq!(p.velocity, look);
    }

    #[test]
    fn a_redirected_wind_charge_flies_along_the_new_owners_look() {
        let mut p = wind_charge();
        let look = Vec3::new(0.0, -1.0, 0.0);
        aim_deflect(&mut p, Some(look), Some(Who::Player), Some([4; 4]), Some(3));
        assert_eq!(p.velocity, look);
        assert_eq!((p.owner, p.owner_uuid), (Some(Who::Player), Some([4; 4])));
        assert_eq!(p.guest, Some(3));
        assert_eq!(p.acceleration, 0.1);
        assert!(p.needs_sync);
    }

    #[test]
    fn with_no_owner_here_it_keeps_its_movement_but_changes_hands() {
        let mut p = wind_charge();
        p.owner_uuid = Some([7; 4]);
        aim_deflect(&mut p, None, None, None, None);
        assert_eq!(p.velocity, Vec3::new(0.0, 1.5, 0.0));
        assert_eq!((p.owner, p.owner_uuid), (None, None));
        assert_eq!(p.acceleration, 0.1);
        assert!(!p.needs_sync);
    }
}
