use super::*;

impl HitLevel<'_> {
    /// Fallback beside `native_living_use_totem`: a killing blow on entity `entity` of type `kind`
    /// from `source` (named as `native_living_incoming_damage` names it) after neither hand
    /// carried a `death_protection` item (`LivingEntity.checkTotemDeathProtection`). Set `stack`
    /// to supply a protective item held outside the hands (the supplying hook owns consuming its
    /// slot), or set `cancel` (or leave `stack` as `None`) to let the entity die. A source that
    /// bypasses invulnerability never reaches it. `native_player_totem` still hears a server
    /// player's save after this. The level is the hit's: its blocks, random and own attachments.
    pub(in crate::game) fn native_living_death_protection(
        &mut self,
        entity: i32,
        kind: &str,
        source: &HurtSource<'_>,
        stack: &mut Option<ItemStack>,
        cancel: &mut bool,
    ) {
        self.fire_living_death_protection(entity, kind, source, stack, cancel);
    }
}
