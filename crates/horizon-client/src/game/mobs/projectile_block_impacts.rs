//! Block callbacks shared by thrown projectiles and fishing bobbers.
use super::{Game, creatures::ProjectileHitter};
use horizon_client::{Result, mobs::Who};
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_world::level::classes::Class;

impl Game<'_> {
    /// The common block-state callbacks before projectile-specific breaking.
    pub(super) fn projectile_block_impact(
        &mut self,
        projectile: &ProjectileHitter,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) -> Result<()> {
        self.bell_projectile_hit(projectile, pos, at, face);
        self.amethyst_projectile_hit(pos);
        // The level is built only for a big dripleaf.
        if self.with_level_at_class(pos, Class::BigDripleaf, |blocks, level, ticks| {
            blocks.big_dripleaf_projectile_hit(
                level,
                ticks,
                BlockPos::new(pos[0], pos[1], pos[2]),
                projectile.id,
            )
        }) {
            self.process_level_events()?;
        }
        Ok(())
    }

    /// `TargetBlock.onProjectileHit`: a target block takes its power from
    /// where the projectile landed and resets after 20 ticks for an arrow, 8
    /// for any other projectile. A player's shot counts as a target hit;
    /// `source` is the projectile itself, for the predicate's `nbt` (none for
    /// a fishing bobber, which keeps no compound here).
    pub(super) fn target_block_hit(
        &mut self,
        p: &ProjectileHitter,
        source: Option<&horizon_client::projectiles::Projectile>,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        let arrow = p.arrow;
        let location = [at.x, at.y, at.z];
        // The level is built only for a target block.
        let hit = self.with_level_at_class(pos, Class::Target, |b, level, ticks| {
            b.target_projectile_hit(level, ticks, block, location, face, arrow)
        });
        if let Some(strength) = hit {
            let _ = self.process_level_events();
            self.native_target_hit(self.dim.id(), pos, strength);
            if p.owner == Some(Who::Player) && (p.guest.is_none() || p.guest == self.lan_acting) {
                self.award_custom_stat("target_hit", 1);
                let projectile = self.projectile_view(p.kind, p.position, |g| {
                    source.and_then(|s| g.projectile_nbt(s))
                });
                self.trigger_target_hit(&projectile, strength);
            }
        }
    }
}
