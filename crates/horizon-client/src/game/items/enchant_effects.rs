//! Enchantment effects on gameplay: thin forwarding shim over
//! `horizon_gameplay::enchant_effects`.
use super::Game;
use super::durability::Wearer;
use horizon_client::{
    enchant::{EffectContext, Enchantments},
    entities::ArmorStand,
    items::{ItemStack, Items},
    mobs::{Damage, DamageKind, Mob, Who},
    motion::PlayerMotion,
};
use horizon_core::{geometry::Vec3, nbt::Tag, position::BlockPos, random::LevelRandom};
use horizon_gameplay::enchant_effects::{self as gp, EnchantEffectsHost, PlayerSlot};
use horizon_world::{
    level::{Behaviours, LevelAccess},
    loot::LootPlace,
    registry::{BlockRegistry, BlockStateId},
};
use serde_json::Value;

pub(in crate::game) use horizon_gameplay::enchant_effects::{
    HitSource, repair_from_xp, stack_enchanted_knockback, stack_is_broken,
    untargeted_enchanted_damage,
};
pub(super) use horizon_gameplay::enchant_effects::{
    MobWeapon, location_disks, location_requirements, look_impulse, soul_speed_modifiers,
    soul_speed_tick, stack_enchanted_damage,
};
#[cfg(test)]
use horizon_gameplay::enchant_effects::{
    PLAYER_SLOTS, block_break_speed_factor, equipment_changes, pick_mending_slot,
    repaired_and_left, weapon_post_attack,
};

impl EnchantEffectsHost for Game<'_> {
    fn player(&self) -> Option<&PlayerMotion> {
        self.player.as_ref()
    }
    fn player_mut(&mut self) -> Option<&mut PlayerMotion> {
        self.player.as_mut()
    }
    fn armor(&self) -> &[Option<ItemStack>; 4] {
        &self.armor
    }
    fn held(&self) -> Option<&ItemStack> {
        self.held()
    }
    fn offhand(&self) -> Option<&ItemStack> {
        self.offhand.as_ref()
    }
    fn player_slot(&self, slot: PlayerSlot) -> &Option<ItemStack> {
        match slot {
            PlayerSlot::Main => &self.inventory[self.selected],
            PlayerSlot::Off => &self.offhand,
            PlayerSlot::Armor(i) => &self.armor[i],
        }
    }
    fn player_slot_mut(&mut self, slot: PlayerSlot) -> &mut Option<ItemStack> {
        match slot {
            PlayerSlot::Main => &mut self.inventory[self.selected],
            PlayerSlot::Off => &mut self.offhand,
            PlayerSlot::Armor(i) => &mut self.armor[i],
        }
    }
    fn player_body_equipment(&self) -> Option<&ItemStack> {
        self.equipment.get(horizon_items::equipment::BODY)
    }
    fn player_saddle_equipment(&self) -> Option<&ItemStack> {
        self.equipment.get(horizon_items::equipment::SADDLE)
    }
    fn location_equipment_changes(&mut self) -> Vec<bool> {
        let current: [Option<&ItemStack>; 8] = [
            self.inventory[self.selected].as_ref(),
            self.offhand.as_ref(),
            self.armor[3].as_ref(),
            self.armor[2].as_ref(),
            self.armor[1].as_ref(),
            self.armor[0].as_ref(),
            self.equipment.get(horizon_items::equipment::BODY),
            self.equipment.get(horizon_items::equipment::SADDLE),
        ];
        gp::equipment_changes(&mut self.location_equipment, &current)
    }
    fn mobs(&self) -> &[Mob] {
        &self.mobs
    }
    fn mob_mut(&mut self, index: usize) -> Option<&mut Mob> {
        self.mobs.get_mut(index)
    }
    fn mob_mut_by_id(&mut self, id: u32) -> Option<&mut Mob> {
        self.mobs.iter_mut().find(|m| m.id == id)
    }
    fn mob_index_find(&mut self, id: u32) -> Option<usize> {
        self.mob_index.find(&self.mobs, id)
    }
    fn armor_stands(&self) -> &[ArmorStand] {
        &self.armor_stands
    }
    fn armor_stand_mut(&mut self, index: usize) -> Option<&mut ArmorStand> {
        self.armor_stands.get_mut(index)
    }
    fn world_random_clone(&self) -> LevelRandom {
        self.world.random.clone()
    }
    fn world_random_mut(&mut self) -> &mut LevelRandom {
        &mut self.world.random
    }
    fn set_world_random(&mut self, random: LevelRandom) {
        self.world.random = random;
    }
    fn world_block(&self, x: i32, y: i32, z: i32) -> BlockStateId {
        self.world.block(x, y, z)
    }
    fn world_items(&self) -> &Items {
        world_items!(self)
    }
    fn world_enchantments(&self) -> &Enchantments {
        &world_stations!(self).enchantments
    }
    fn res_items(&self) -> &Items {
        self.res.items()
    }
    fn res_enchantments(&self) -> &Enchantments {
        &self.stations().enchantments
    }
    fn res_behaviours(&self) -> &Behaviours {
        self.res.behaviours()
    }
    fn block_registry(&self) -> &BlockRegistry {
        &self.pack.assets.registry
    }
    fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
    fn is_logical_server(&self) -> bool {
        self.is_logical_server()
    }
    fn is_client_execution_role(&self) -> bool {
        self.options.execution_role.is_client()
    }
    fn is_creative(&self) -> bool {
        self.creative
    }
    fn is_riding(&self) -> bool {
        self.riding.is_some()
    }
    fn yaw_pitch(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }
    fn own_entity_id(&self) -> i32 {
        self.own_entity_id()
    }
    fn has_dragon(&self, id: u32) -> bool {
        self.dragon.get(id).is_some()
    }
    fn is_staff_vanished(&self) -> bool {
        self.current_staff_vanished()
    }
    fn mending_acting_player(&mut self) -> Option<u128> {
        (self.serving.is_some() || self.options.dedicated.is_some())
            .then(|| self.native_acting_id())
    }
    fn native_lifecycle_epoch(&self) -> Option<mod_api::WorldEpoch> {
        self.native_lifecycle.epoch()
    }
    fn take_enchant_modifiers(&mut self) -> Vec<(String, String, f64, String)> {
        std::mem::take(&mut self.potions.enchant_modifiers)
    }
    fn set_enchant_modifiers(&mut self, modifiers: Vec<(String, String, f64, String)>) {
        self.potions.enchant_modifiers = modifiers;
    }

    fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace {
        self.hit_place(origin)
    }
    fn entity_origin(&self, id: u32) -> Option<[f64; 3]> {
        self.entity_origin(id)
    }
    fn item_combat_stack(&self, stack: &ItemStack) -> ItemStack {
        self.item_combat_stack(stack)
    }
    fn stack_melee_damage_type(
        &self,
        held: Option<&ItemStack>,
        motion: (f64, bool),
        player: bool,
    ) -> String {
        self.stack_melee_damage_type(held, motion, player)
    }
    fn item_durability_cancel_loss(&mut self, stack: &ItemStack, loss: u32, wearer: Wearer) -> u32 {
        self.item_durability_cancel_loss(stack, loss, wearer)
    }
    fn damage_item_loss(&mut self, stack: &ItemStack, loss: u32, wearer: Wearer) -> u32 {
        self.damage_item_loss(stack, loss, wearer)
    }
    fn trigger_item_durability(&mut self, stack: &ItemStack, damage: i32) {
        self.trigger_item_durability(stack, damage);
    }
    fn apply_custom_damage_effect(
        &self,
        slot: usize,
        attacker: mod_api::EntityRef,
        victim: mod_api::EntityRef,
        weapon: &mod_api::ItemStack,
        level: u32,
        config: &Tag,
        value: f32,
    ) -> f32 {
        let Some(effect) = super::mods::ENCHANTMENT_DAMAGE_EFFECTS
            .get()
            .and_then(|effects| effects.get(slot))
        else {
            return value;
        };
        effect.apply(
            self,
            &mod_api::EnchantmentDamageContext {
                attacker: mod_api::LivingRef::new(attacker),
                victim,
                weapon,
                level,
                config,
            },
            value,
        )
    }
    fn can_mace_smash(&self, fall_distance: f64, fall_flying: bool) -> bool {
        super::mace::can_smash(fall_distance, fall_flying)
    }
    fn mace_smash_damage(
        &mut self,
        held: &ItemStack,
        fall_distance: f64,
        ctx: &EffectContext<'_>,
    ) -> f32 {
        let ctx = EffectContext {
            items: Some(world_items!(self)),
            ..*ctx
        };
        super::mace::stack_smash_damage(
            &world_stations!(self).enchantments,
            held,
            fall_distance,
            &ctx,
            &mut self.world.random,
        )
    }
    fn damage_kind(&self, id: &str) -> DamageKind {
        Self::damage_kind(&self.health_resources.damage, id)
    }
    fn play_audio(&mut self, sound: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32) {
        self.audio.play(sound, at, volume, pitch);
    }
    fn native_enchant_effect(
        &mut self,
        enchantment: &str,
        kind: &str,
        data: &Tag,
        level: u32,
        victim: u32,
    ) {
        self.native_enchant_effect(enchantment, kind, data, level, victim);
    }
    fn native_enchant_effect_v2(&mut self, call: mod_api::__private::EnchantEffectV2Call<'_>) {
        self.native_enchant_effect_v2(call);
    }
    fn mob_effect_id(&self, raw: &str) -> Option<&'static str> {
        super::potions::mob_effect_id(raw)
    }
    fn add_player_effect_by(
        &mut self,
        effect: horizon_client::effects::EffectInstance,
        cause: &str,
    ) {
        self.add_player_effect_by(effect, cause);
    }
    fn on_mob_effect_added(
        &mut self,
        id: &str,
        entity: i32,
        amplifier: i32,
        ticks: i32,
        new: bool,
    ) {
        self.mod_effect_added(id, Some(entity), amplifier, new);
        self.effect_added_detail(id, Some(entity), amplifier, ticks, new, "unknown");
    }
    fn spawn_lightning_bolt(&mut self, at: [f64; 3], cause: Option<Option<u32>>) {
        self.spawn_bolt(at, false);
        if let Some(cause) = cause
            && let Some(bolt) = self.bolts.last_mut()
        {
            bolt.cause = Some(cause);
        }
    }
    fn level_sound_from_effect<'a>(&self, effect: &'a Value, level: u32) -> Option<&'a str> {
        super::projectile_spawned::level_sound(effect, level)
    }
    fn sample_float_provider(&mut self, value: &Value) -> Option<f32> {
        super::projectile_spawned::float_provider(value)
            .map(|provider| provider.sample(&mut self.world.random))
    }
    fn damage_held(&mut self, amount: u32) {
        self.damage_held(amount);
    }
    fn trigger_wind_burst(
        &mut self,
        feet: [f64; 3],
        radius: f32,
        knockback: f32,
        attributed: bool,
    ) {
        let wielder = self.own_entity_id() as u32;
        let cause = super::wind::BurstCause {
            source: attributed.then_some(wielder),
            owner: attributed.then_some(wielder),
        };
        let event = crate::game::sculk::BlastEventSource {
            source: attributed.then_some(horizon_client_core::who::EventSource::Player),
            owner: None,
            guest: self.lan_acting.filter(|_| attributed),
            exploding: false,
            source_bounds: None,
        };
        let _ = self.wind_burst(
            feet,
            radius,
            knockback,
            super::wind::Source::WIND_BURST
                .with_cause(cause)
                .with_event(event),
        );
    }
    fn dragon_thorns(&mut self, attacker: u32, min: f32, max: f32) {
        self.dragon_thorns(attacker, min, max);
    }
    fn hurt_mob_by_player_thorns(
        &mut self,
        index: usize,
        damage: f32,
        source: Damage,
        attacker: u32,
    ) {
        let alive = self.mobs[index].alive();
        if self.hurt_by_player(index, damage, source) {
            if alive && !self.mobs[index].alive() {
                self.native_kill_event(index);
            }
            self.remember_mob_player_credit(attacker);
        }
    }
    fn damage_player_equipment(&mut self, slot: mod_api::EquipmentSlot, amount: i32) {
        self.damage_player_equipment(slot, amount);
    }
    fn dragon_effect_random(&mut self, id: u32) -> Option<f32> {
        self.dragon_effect_random(id)
    }
    fn mob_hits_player_caused(
        &mut self,
        damage: f32,
        from: [f64; 3],
        kind: &str,
        wearer: Option<u32>,
    ) {
        self.mob_hits_player_caused(damage, from, kind, wearer);
    }
    fn mob_hits_mob(&mut self, id: u32, damage: f32, source: Damage) {
        self.mob_hits_mob(id, damage, source);
    }
    fn lan_entity_event(&mut self, id: i32, event: i8, at: [f64; 3]) {
        self.lan_entity_event(id, event, at);
    }
    fn native_xp_repair_ratio(
        &self,
        player: u128,
        stack: &ItemStack,
        experience: u32,
        ratio: &mut f32,
    ) {
        self.native_xp_repair_ratio(player, stack, experience, ratio);
    }
    fn native_player_item_mend(
        &mut self,
        player: u128,
        item: &str,
        repair: &mut u32,
        experience: &mut u32,
    ) {
        if let Some(name) = self
            .native_server_players()
            .into_iter()
            .find(|p| p.uuid() == player)
            .and_then(|p| self.player_name(p))
        {
            self.native_player_item_mend(player, &name, item, repair, experience);
        }
    }
    fn native_living_equipment_change(
        &mut self,
        id: u32,
        kind: &str,
        slot: &str,
        from: Option<&ItemStack>,
        to: Option<&ItemStack>,
    ) {
        self.native_living_equipment_change(id, kind, slot, from, to);
    }
    fn stand_soul_speed(&mut self, index: usize, changed: [bool; 8], run: [bool; 8]) {
        self.stand_soul_speed(index, changed, run);
    }
    fn is_unobstructed(&mut self, pos: BlockPos, placed: BlockStateId) -> bool {
        self.with_level(|_, level, _| level.is_unobstructed(pos, placed))
    }
    fn level_set(&mut self, pos: [i32; 3], state: BlockStateId) -> bool {
        self.level_set(pos, state).is_ok()
    }
    fn post_block_game_event(
        &mut self,
        event: &'static str,
        pos: [i32; 3],
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        self.post_block_game_event(event, pos, who, state);
    }
    fn lan_acting(&self) -> Option<u32> {
        self.lan_acting
    }
    fn has_active_dragon_with_id(&self, id: u32) -> bool {
        self.dragon.as_ref().is_some_and(|d| d.id == id)
    }
    fn stack_to_api(&self, stack: &ItemStack) -> Option<mod_api::ItemStack> {
        use crate::game::api_values::TryIntoApi;
        stack.try_into_api().ok()
    }
}

impl Game<'_> {
    pub(super) fn mining_efficiency(&mut self) -> f32 {
        gp::mining_efficiency(self)
    }
    pub(super) fn block_break_speed(&mut self) -> f32 {
        gp::block_break_speed(self)
    }
    pub(super) fn submerged_mining_speed(&self) -> f32 {
        gp::submerged_mining_speed(self)
    }
    pub(super) fn durability_loss(
        &mut self,
        stack: &ItemStack,
        amount: u32,
        wearer: Wearer,
    ) -> u32 {
        gp::durability_loss(self, stack, amount, wearer)
    }
    pub(super) fn wear(&mut self, stack: &ItemStack, amount: u32) -> u32 {
        gp::wear(self, stack, amount)
    }
    pub(super) fn enchant_damage_bonus(&mut self, target: &str, victim: Option<u32>) -> f32 {
        gp::enchant_damage_bonus(self, target, victim)
    }
    pub(super) fn enchanted_damage(&mut self, target: &str, base: f32, victim: Option<u32>) -> f32 {
        gp::enchanted_damage(self, target, base, victim)
    }
    pub(super) fn weapon_enchanted_damage(
        &mut self,
        held: &ItemStack,
        actors: Option<(u32, u32)>,
        target: &str,
        damage_type: &str,
        base: f32,
        direct_motion: Option<(f64, bool)>,
    ) -> f32 {
        gp::weapon_enchanted_damage(self, held, actors, target, damage_type, base, direct_motion)
    }
    /// The victim's position for an effect context's ORIGIN, including
    /// another player on the server and non-living targets of a trident.
    pub(in crate::game) fn entity_origin(&self, id: u32) -> Option<[f64; 3]> {
        self.mob_by_id(id)
            .map(|m| [m.position.x, m.position.y, m.position.z])
            .or_else(|| {
                (id == self.own_entity_id() as u32)
                    .then_some(self.player.as_ref())
                    .flatten()
                    .map(|p| [p.position.x, p.position.y, p.position.z])
            })
            .or_else(|| {
                let hub = &self.lan.as_ref()?.hub;
                hub.guests
                    .find_entity(id as i32, |g| hub.here(g))
                    .map(|g| g.position)
            })
            .or_else(|| self.target_position(self.level_entity(id as i32)?))
    }
    /// `Enchantment.entityContext` for the player using an item, or
    /// `damageContext` when that player is the victim.
    pub(super) fn player_enchantment_place(&self) -> LootPlace {
        self.hit_place(self.target_position(super::commands::Target::Player))
    }
    pub(super) fn evaluate_weapon_damage(
        &mut self,
        held: &ItemStack,
        actors: Option<(u32, u32)>,
        ctx: EffectContext<'_>,
        base: f32,
    ) -> f32 {
        gp::evaluate_weapon_damage(self, held, actors, ctx, base)
    }
    pub(in crate::game) fn mob_melee_amount_on_player(
        &mut self,
        attacker: u32,
        amount: f32,
        motion: Option<(f64, bool)>,
    ) -> (f32, String) {
        gp::mob_melee_amount_on_player(self, attacker, amount, motion)
    }
    pub(in crate::game) fn mob_weapon_damage_for_mob(
        &mut self,
        source: Damage,
        target: u32,
        amount: f32,
        motion: Option<(f64, bool)>,
    ) -> (f32, Damage) {
        gp::mob_weapon_damage_for_mob(self, source, target, amount, motion)
    }
    pub(in crate::game) fn mob_post_piercing_attack(&mut self, attacker: u32) {
        gp::mob_post_piercing_attack(self, attacker);
    }
    pub(super) fn extra_knockback(
        &mut self,
        target_kind: &str,
        origin: Option<[f64; 3]>,
        scale: f32,
    ) -> (f32, bool) {
        gp::extra_knockback(self, target_kind, origin, scale)
    }
    pub(super) fn extra_knockback_direction(&self) -> (f64, f64) {
        gp::extra_knockback_direction(self)
    }
    pub(super) fn stop_sprint_after_extra_knockback(&mut self) {
        gp::stop_sprint_after_extra_knockback(self);
    }
    pub(super) fn post_attack(
        &mut self,
        mob: usize,
        weapon: Option<&ItemStack>,
        damage_type: &str,
    ) {
        gp::post_attack(self, mob, weapon, damage_type);
    }
    pub(in crate::game) fn item_post_attack(
        &mut self,
        stack: &ItemStack,
        victim: Who,
        attacker: Option<Who>,
        direct: &str,
        damage_type: &str,
        bursts: bool,
    ) {
        gp::item_post_attack(self, stack, victim, attacker, direct, damage_type, bursts);
    }
    pub(in crate::game) fn item_post_attack_from(
        &mut self,
        stack: &ItemStack,
        victim: Who,
        attacker: Option<Who>,
        source: HitSource<'_>,
        damage_type: &str,
        bursts: bool,
    ) {
        gp::item_post_attack_from(self, stack, victim, attacker, source, damage_type, bursts);
    }
    pub(super) fn projectile_weapon_post_attack(
        &mut self,
        owner: Option<Who>,
        weapon: &ItemStack,
        victim: Who,
        direct: &str,
        damage_type: &str,
    ) {
        gp::projectile_weapon_post_attack(self, owner, weapon, victim, direct, damage_type);
    }
    pub(super) fn hit_block_enchantment_effects(
        &mut self,
        weapon: &ItemStack,
        pos: BlockPos,
        location: Vec3,
        projectile: &str,
        owner: Option<Who>,
        guest: Option<u32>,
    ) {
        gp::hit_block_enchantment_effects(self, weapon, pos, location, projectile, owner, guest);
    }
    pub(in crate::game) fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace {
        let biome = origin.and_then(|p| self.loot_biome(p.map(|v| v.floor() as i32)));
        let mut level = self.loot_level(biome);
        level.thundering = self.thundering_now();
        LootPlace {
            origin,
            level: Some(level),
            ..Default::default()
        }
    }
    pub(in crate::game) fn dispatch_weapon_post_attack(
        &mut self,
        weapon: &ItemStack,
        attacker_id: u32,
        attacker_kind: &str,
        victim_id: u32,
        victim_kind: &str,
        victim_origin: Option<[f64; 3]>,
        damage_type: &str,
        captured_motion: Option<(f64, bool)>,
    ) {
        gp::dispatch_weapon_post_attack(
            self,
            weapon,
            attacker_id,
            attacker_kind,
            victim_id,
            victim_kind,
            victim_origin,
            damage_type,
            captured_motion,
        );
    }
    pub(super) fn mob_weapon_snapshot(&self, id: u32) -> Option<MobWeapon> {
        gp::mob_weapon_snapshot(self, id)
    }
    pub(super) fn mob_weapon_post_attack_on_mob(
        &mut self,
        attacker: MobWeapon,
        victim_id: u32,
        damage_type: &str,
    ) {
        gp::mob_weapon_post_attack_on_mob(self, attacker, victim_id, damage_type);
    }
    pub(super) fn mob_weapon_post_attack_on_player(
        &mut self,
        attacker: MobWeapon,
        damage_type: &str,
    ) {
        gp::mob_weapon_post_attack_on_player(self, attacker, damage_type);
    }
    pub(super) fn post_piercing_attack(&mut self) {
        gp::post_piercing_attack(self);
    }
    pub(super) fn post_attack_bursts(
        &mut self,
        held: &ItemStack,
        victim: &str,
        origin: Option<[f64; 3]>,
        attacker: Option<&str>,
        direct: &str,
    ) {
        gp::post_attack_bursts(self, held, victim, origin, attacker, direct);
    }
    pub(super) fn thorns(&mut self, attacker: u32) {
        gp::thorns(self, attacker);
    }
    pub(super) fn thorns_damage(&mut self) -> Vec<f32> {
        gp::thorns_damage(self)
    }
    pub(super) fn stab_post_attack(
        &mut self,
        attacker: u32,
        target: u32,
        damage_type: &'static str,
    ) {
        gp::stab_post_attack(self, attacker, target, damage_type);
    }
    pub(in crate::game) fn mob_post_attack(
        &mut self,
        target: u32,
        attacker: Option<Who>,
        direct: Option<&str>,
        damage_type: Option<&str>,
    ) {
        gp::mob_post_attack(self, target, attacker, direct, damage_type);
    }
    pub(in crate::game) fn mob_post_attack_from(
        &mut self,
        target: u32,
        attacker: Option<Who>,
        source: HitSource<'_>,
        damage_type: Option<&str>,
    ) {
        gp::mob_post_attack_from(self, target, attacker, source, damage_type);
    }
    pub(super) fn wear_mob_piece(&mut self, id: u32, slot: usize, amount: u32) {
        gp::wear_mob_piece(self, id, slot, amount);
    }
    pub(in crate::game) fn mending(&mut self, amount: u32) -> u32 {
        gp::mending(self, amount)
    }
    pub(super) fn process_ammo_use(&mut self, weapon: &ItemStack, ammo: &ItemStack) -> i32 {
        gp::process_ammo_use(self, weapon, ammo)
    }
    pub(super) fn tick_soul_speed(&mut self, force: bool) -> Option<([f64; 3], [f64; 3])> {
        gp::tick_soul_speed(self, force)
    }
    #[cfg(test)]
    fn wear_boots(&mut self, amount: u32) {
        gp::wear_boots(self, amount);
    }
    pub(super) fn location_changed_effects(
        &mut self,
        from: [f64; 3],
        was_on_ground: bool,
        force: bool,
    ) {
        gp::location_changed_effects(self, from, was_on_ground, force);
    }
    pub(super) fn armor_stand_location_effects(&mut self, index: usize, landed: bool) {
        gp::armor_stand_location_effects(self, index, landed);
    }
    pub(in crate::game) fn stack_broken(&self, stack: &ItemStack) -> bool {
        gp::stack_broken(self, stack)
    }
    pub(super) fn replace_disk(&mut self, effect: &Value, level: u32, at: [f64; 3], who: Who) {
        gp::replace_disk(self, effect, level, at, who);
    }
    pub(crate) fn wears_burn_from_stepping_immunity(&self) -> bool {
        gp::wears_burn_from_stepping_immunity(self)
    }
    pub(super) fn apply_enchantment_attributes(&mut self) {
        gp::apply_enchantment_attributes(self);
    }
}

#[cfg(test)]
#[path = "enchant_effects/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "enchant_effects/impulse_rounding_tests.rs"]
mod impulse_rounding_tests;
