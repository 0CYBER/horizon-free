use super::{Aim, Damage, DamageLevel, Mob};

impl Mob {
    /// `damage` of a blow dealt by a projectile (`motion`: its horizontal movement) whose owner
    /// is `aim`. `direct_large_fireball` marks the direct entity a large
    /// fireball, which a ghast reflects; the small sibling keeps the same
    /// `fireball` damage kind without reflecting.
    pub fn damage_projectile(
        &mut self,
        level: &mut DamageLevel<'_>,
        amount: f32,
        source: Damage,
        aim: Option<Aim>,
        motion: [f64; 2],
        direct_large_fireball: bool,
    ) -> bool {
        self.projectile_motion = Some(motion);
        let large = std::mem::replace(&mut self.direct_large_fireball, direct_large_fireball);
        let hurt = self.damage_aimed(level, amount, source, aim);
        self.direct_large_fireball = large;
        self.projectile_motion = None;
        hurt
    }
}
