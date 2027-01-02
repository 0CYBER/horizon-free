// Potion `AreaEffectCloud` NBT serialization, ticking, creeper clouds, and dosing.

/// `AreaEffectCloud.readAdditionalSaveData` for the fields a client cloud keeps:
/// its position, lifetime, radius and use settings, and the potion it carries.
/// The owner is kept as its stored UUID; the live owner resolves from it in
/// `load_potion_cloud_transferred`. The entity id is the caller's.
pub(super) fn potion_cloud_from_nbt(tag: &Tag) -> Option<(Vec3, Breath)> {
    use horizon_client::save::{float, number, text};
    let at = horizon_client::entity_nbt::position(tag)?;
    let motion = horizon_client::entity_nbt::loaded_motion(tag);
    let int = |key, default| number(tag.get(key)).map_or(default, |v| v as i32);
    let real = |key, default| float(tag.get(key)).map_or(default, |v| v as f32);
    let contents = tag.get("potion_contents");
    // `PotionContents.CODEC`: a bare string is the potion's id.
    let potion = match contents {
        Some(Tag::String(id)) => Some(id.to_string_lossy()),
        _ => contents.and_then(|c| text(c.get("potion"))),
    };
    let mut effects = potion
        .and_then(|id| brewing::potion(&horizon_world::datafix::dynamic::namespaced(&id)))
        .map_or_else(Vec::new, |p| p.effects.to_vec());
    let (mut hidden, mut ambient) = (Vec::new(), Vec::new());
    if let Some(Tag::List(custom)) = contents.and_then(|c| c.get("custom_effects")) {
        for effect in custom {
            let Some(def) = text(effect.get("id"))
                .and_then(|id| brewing::effect(&horizon_world::datafix::dynamic::namespaced(&id)))
            else {
                continue;
            };
            let duration = number(effect.get("duration")).unwrap_or(0) as i32;
            let amp = number(effect.get("amplifier")).unwrap_or(0).clamp(0, 255) as i32;
            effects.push((def.id, duration, amp));
            if number(effect.get("show_particles")) == Some(0) {
                hidden.push(def.id);
            }
            if number(effect.get("ambient")).unwrap_or(0) != 0 {
                ambient.push(def.id);
            }
        }
    }
    let color = contents
        .and_then(|c| number(c.get("custom_color")))
        .map_or_else(
            || {
                horizon_client_core::potions::effects_color(
                    effects
                        .iter()
                        .filter(|(id, ..)| !hidden.contains(id))
                        .map(|(id, _, amp)| (*id, *amp)),
                )
            },
            |color| color as u32,
        );
    Some((
        at,
        Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id: 0,
            at: [at.x, at.y, at.z],
            motion: [motion.x, motion.y, motion.z],
            radius: real("Radius", 3.0).clamp(0.0, 32.0),
            age: int("Age", 0),
            duration: int("Duration", -1),
            from_dragon: false,
            victims: Vec::new(),
            potion: Some(PotionCloud {
                settings: CloudSettings {
                    wait_time: int("WaitTime", 20),
                    reapplication_delay: int("ReapplicationDelay", 20),
                    radius_on_use: real("RadiusOnUse", 0.0),
                    duration_on_use: int("DurationOnUse", 0),
                    duration_scale: real("potion_duration_scale", 1.0),
                },
                effects,
                hidden,
                ambient,
                radius_per_tick: real("RadiusPerTick", 0.0),
                color,
                custom_particle: tag.get("custom_particle").cloned(),
                victims: Vec::new(),
                source: Text::translate("entity.minecraft.area_effect_cloud", &[]),
                owner: None,
                guest: None,
                owner_uuid: horizon_client::entity_nbt::owner_uuid(tag),
                has_custom_color: contents.and_then(|c| c.get("custom_color")).is_some(),
                custom_name: contents.and_then(|c| c.get("custom_name")).cloned(),
            }),
        },
    ))
}

/// `AreaEffectCloud.addAdditionalSaveData`: the lifetime, radius and use
/// settings with the effects the cloud applies, as `custom_effects` with the
/// colour they were drawn in. The client keeps no potion id, so a cloud that
/// came from a named potion is written effect by effect.
pub(super) fn potion_cloud_to_nbt(c: &Breath, uuid: [i32; 4], raw: Option<&Tag>) -> Tag {
    use horizon_core::nbt::Compound;
    let Some(potion) = &c.potion else {
        return Tag::End;
    };
    let at = Vec3::new(c.at[0], c.at[1], c.at[2]);
    let motion = Vec3::new(c.motion[0], c.motion[1], c.motion[2]);
    // A loaded cloud keeps the Rotation it was saved with (`Entity.load`);
    // the model has no slot for it, so the saved compound supplies it.
    let rotation = raw.map_or([0.0; 2], horizon_client::entity_nbt::loaded_rotation);
    let mut tag = horizon_client::entity_nbt::entity_base_tag(
        "minecraft:area_effect_cloud",
        at,
        motion,
        rotation,
        uuid,
        raw,
    );
    let custom: Vec<Tag> = potion
        .effects
        .iter()
        .map(|(id, duration, amplifier)| {
            let mut effect = Compound::new();
            effect.insert("id".into(), Tag::String(brewing::namespaced(id).into()));
            effect.insert("duration".into(), Tag::Int(*duration));
            effect.insert("amplifier".into(), Tag::Int(*amplifier));
            if potion.hidden.contains(id) {
                effect.insert("show_particles".into(), Tag::Byte(0));
            }
            if potion.ambient.contains(id) {
                effect.insert("ambient".into(), Tag::Byte(1));
            }
            Tag::Compound(effect)
        })
        .collect();
    let mut contents = Compound::new();
    contents.insert("custom_effects".into(), Tag::List(custom));
    if potion.has_custom_color {
        contents.insert("custom_color".into(), Tag::Int(potion.color as i32));
    }
    if let Some(name) = &potion.custom_name {
        contents.insert("custom_name".into(), name.clone());
    }
    let Tag::Compound(map) = &mut tag else {
        return tag;
    };
    map.insert("Age".into(), Tag::Int(c.age));
    map.insert("Duration".into(), Tag::Int(c.duration));
    map.insert("Radius".into(), Tag::Float(c.radius.to_bits()));
    map.insert(
        "RadiusPerTick".into(),
        Tag::Float(potion.radius_per_tick.to_bits()),
    );
    if let Some(particle) = &potion.custom_particle {
        map.insert("custom_particle".into(), particle.clone());
    }
    map.insert("WaitTime".into(), Tag::Int(potion.settings.wait_time));
    map.insert(
        "ReapplicationDelay".into(),
        Tag::Int(potion.settings.reapplication_delay),
    );
    map.insert(
        "RadiusOnUse".into(),
        Tag::Float(potion.settings.radius_on_use.to_bits()),
    );
    map.insert(
        "DurationOnUse".into(),
        Tag::Int(potion.settings.duration_on_use),
    );
    map.insert(
        "potion_duration_scale".into(),
        Tag::Float(potion.settings.duration_scale.to_bits()),
    );
    // Vanilla writes the key only while the contents differ from
    // PotionContents.EMPTY (`PotionContents.equals`): a custom colour or
    // name present counts even at the default water colour / with no
    // effects, because present is not equal to absent.
    if !(potion.effects.is_empty() && !potion.has_custom_color && potion.custom_name.is_none()) {
        map.insert("potion_contents".into(), Tag::Compound(contents));
    }
    // `EntityReference.store(owner, output, "Owner")`: the owner's UUID,
    // written while the cloud has one.
    if let Some(uuid) = potion.owner_uuid {
        map.insert("Owner".into(), Tag::IntArray(uuid.to_vec()));
    }
    tag
}

impl Game<'_> {
    /// `AreaEffectCloud.updateParticle`'s options resolved against this game:
    /// a block payload becomes its sprite, tint and wire state, an item
    /// payload its ground-model layers over the stack a LAN host sends.
    /// Anything else is the codec's own decode; an undecodable
    /// `custom_particle` falls back to the potion-coloured entity effect.
    pub(in crate::game) fn resolved_cloud_particle(
        &self,
        cloud: &PotionCloud,
        at: [f64; 3],
    ) -> (
        ParticleOptions,
        Option<horizon_world::registry::BlockStateId>,
    ) {
        let fallback = || (cloud.particle(), None);
        let Some(Tag::Compound(map)) = cloud.custom_particle.as_ref() else {
            return fallback();
        };
        let Some(Tag::String(name)) = map.get(&"type".into()) else {
            return fallback();
        };
        let Some(ty) = ParticleType::from_name(&name.to_string_lossy()) else {
            return fallback();
        };
        match ty {
            ParticleType::Block
            | ParticleType::BlockCrumble
            | ParticleType::BlockMarker
            | ParticleType::FallingDust
            | ParticleType::DustPillar => {
                let Some(field) = map.get(&"block_state".into()) else {
                    return fallback();
                };
                let Some((id, props)) = cloud_particle::block_state_parts(field) else {
                    return fallback();
                };
                let state = horizon_world::chunk::BlockState {
                    name: id,
                    properties: props.into_iter().collect(),
                };
                let Ok(state) = self.pack.assets.registry.resolve(&state) else {
                    return fallback();
                };
                let pos = at.map(|v| v.floor() as i32);
                let (sprite, tint) = self
                    .particle_sprite(state, pos)
                    .unwrap_or_else(|| ("block/stone".into(), 0xFFFFFF));
                let options = ParticleOptions::block(ty, sprite, tint)
                    .with_source(&self.res.facts().get(state).name);
                (options, Some(state))
            }
            ParticleType::Item => {
                let Some(field) = map.get(&"item".into()) else {
                    return fallback();
                };
                let Some(stack) = cloud_particle::item_particle_stack(field) else {
                    return fallback();
                };
                let options = ParticleOptions {
                    item_stack: Some(stack.clone()),
                    ..self.item_particle(&stack)
                };
                (options, None)
            }
            _ => fallback(),
        }
    }
}

impl Game<'_> {
    /// The dragon's breath (`AreaEffectCloud` with instant damage at
    /// `amplifier`) on a mob: what a cloud puts on it, `indirectMagic(cloud,
    /// dragon)` with no owner to credit (the dragon is not a mob here).
    pub(super) fn breath_affect_mob(
        &mut self,
        mob: u32,
        amplifier: i32,
        at: [f64; 3],
        nbt: Option<std::sync::Arc<Tag>>,
    ) {
        let source = Text::translate("entity.minecraft.area_effect_cloud", &[]);
        let effect = [("instant_damage", 1, amplifier)];
        // DragonFireball.onHit and the flame phase: `setPotionDurationScale(0.25)`.
        self.cloud_affect(
            Victim::Mob(mob),
            &effect,
            (&[], &[], 0.25),
            at,
            &source,
            (None, None),
            nbt,
        );
    }
}

impl Game<'_> {
    /// `AreaEffectCloud.readAdditionalSaveData`: loaded clouds join the same
    /// simulation as lingering potions, with their own timing and potion data.
    /// The caller retains their UUID and original compound for command queries.
    pub(super) fn load_potion_cloud(&mut self, tag: &Tag) -> Option<u32> {
        self.load_potion_cloud_transferred(tag, None)
    }
    pub(super) fn load_potion_cloud_transferred(
        &mut self,
        tag: &Tag,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) -> Option<u32> {
        let (_, mut cloud) = potion_cloud_from_nbt(tag)?;
        let id = self.take_entity_id();
        cloud.id = id;
        // `EntityReference.read` keeps the owner as its UUID; `getOwner`
        // resolves it against the level, so a loaded cloud whose thrower is
        // in place kills and is named as a live cloud's does. The tick
        // re-resolves while it is still missing (the owner may load later).
        if let Some(potion) = cloud.potion.as_mut()
            && let Some(uuid) = potion.owner_uuid
        {
            let (owner, guest) = self.resolve_cloud_owner(uuid);
            potion.owner = owner;
            potion.guest = guest;
        }
        if let Some(state) = transferred {
            self.adopt_transferred_entity_state(id, state);
        }
        self.breath_clouds.push(cloud);
        Some(id)
    }
    /// `EntityReference.getEntity` for a cloud's owner UUID: the player in
    /// place, a hosted guest by connection, or the mob with that UUID;
    /// nothing for any other entity (vanilla's owner is a `LivingEntity`).
    fn resolve_cloud_owner(&self, uuid: [i32; 4]) -> (Option<Who>, Option<u32>) {
        use crate::game::commands::Target;
        // `target_by_uuid`, not `target_with_uuid`: the latter's entity
        // fallback excludes players, so a hosted guest's UUID would never
        // resolve outside their turn; `target_by_uuid` finds the guest by
        // connection first, then falls back to the same entity lookup.
        match self.target_by_uuid(horizon_client::lan::playerdata::ints_uuid(uuid)) {
            Some(Target::Player) => (Some(Who::Player), None),
            Some(Target::Guest(conn)) => (Some(Who::Player), Some(conn)),
            Some(Target::Mob(id)) => (Some(Who::Mob(id)), None),
            _ => (None, None),
        }
    }
    /// `AreaEffectCloud.readAdditionalSaveData` on an existing resident cloud
    /// (`EntityDataAccessor.setData`): reuses `potion_cloud_from_nbt` to update
    /// position, motion, age, duration, radius, and potion settings/effects
    /// without inventing potion settings for dragon-breath clouds or dropping
    /// entity ID, join order, attachment lifetime, dragon flag, victim history,
    /// and with the thrower kept unless `Owner` changed.
    pub(in crate::game) fn merge_potion_cloud_nbt(&mut self, id: u32, tag: &Tag) -> bool {
        let Some(index) = self.breath_clouds.iter().position(|c| c.id == id) else {
            return false;
        };
        let Some((_, fresh)) = potion_cloud_from_nbt(tag) else {
            return false;
        };
        let owner_uuid = fresh.potion.as_ref().and_then(|p| p.owner_uuid);
        let owner = owner_uuid.map_or((None, None), |uuid| self.resolve_cloud_owner(uuid));
        self.breath_clouds.update(index, |cloud| {
            cloud.at = fresh.at;
            cloud.motion = fresh.motion;
            cloud.radius = fresh.radius;
            cloud.age = fresh.age;
            cloud.duration = fresh.duration;
            if let (Some(potion), Some(fresh_potion)) = (cloud.potion.as_mut(), fresh.potion) {
                potion.settings = fresh_potion.settings;
                potion.effects = fresh_potion.effects;
                potion.hidden = fresh_potion.hidden;
                potion.ambient = fresh_potion.ambient;
                potion.radius_per_tick = fresh_potion.radius_per_tick;
                potion.color = fresh_potion.color;
                potion.has_custom_color = fresh_potion.has_custom_color;
                potion.custom_name = fresh_potion.custom_name;
                potion.custom_particle = fresh_potion.custom_particle;
                if potion.owner_uuid != owner_uuid {
                    potion.owner_uuid = owner_uuid;
                    (potion.owner, potion.guest) = owner;
                    potion.source = fresh_potion.source;
                }
            }
        });
        true
    }
    /// `AreaEffectCloud.tick` for the lingering potions' clouds: the client
    /// tick's particles, then the server tick.
    pub(in crate::game) fn tick_potion_clouds(&mut self) {
        // What a tick that stopped before its mobs left is not dosed late.
        self.potions.cloud_doses.due.clear();
        self.potions.cloud_doses.nbt.clear();
        if self.breath_clouds.iter().all(|c| c.potion.is_none()) {
            return;
        }
        // `AreaEffectCloud.serverTick`'s `getEntitiesOfClass(LivingEntity, box)`
        // passes `EntitySelector.NO_SPECTATORS`, then `isAffectedByPotions`
        // (`!isDeadOrDying`): a spectator is never a victim, so it gets no
        // effect and uses up none of the cloud's radius or duration.
        let players: Vec<FightPlayer> = self
            .fight_players()
            .into_iter()
            .filter(|p| p.alive && !p.spectator)
            .collect();
        let first_mob = self.mobs.iter().map(|m| m.join).min();
        let mut clouds = self.breath_clouds.lift();
        #[cfg(test)]
        crate::game::entity::taken_pass_tests::after_take(self);
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut expired: Vec<u32> = Vec::new();
        clouds.retain_mut(|c| {
            let keep = c.potion.is_none()
                || !ticking(c.at[0].floor() as i32, c.at[2].floor() as i32)
                || self.tick_potion_cloud(c, &players, first_mob);
            if !keep {
                expired.push(c.id);
            }
            keep
        });
        self.breath_clouds
            .restore(clouds, RestoreOrder::SpawnsFirst);
        // A cloud that expired on its own takes its `noPhysics` write with it.
        for id in expired {
            self.forget_destroyed_entity(id);
        }
    }
    /// `AreaEffectCloud.serverTick`: configured lifetime/radius changes and
    /// five-tick doses, with each victim's configured reapplication delay.
    /// The mobs' doses of a cloud a mob joined before (`first_mob`) wait for
    /// its place in the mob loop ([`CloudDoses`]). False once the cloud is gone.
    fn tick_potion_cloud(
        &mut self,
        c: &mut Breath,
        players: &[FightPlayer],
        first_mob: Option<JoinSeq>,
    ) -> bool {
        // `Entity.baseTick`: an `AreaEffectCloud` is fire-immune, so a positive
        // loaded `Fire` is cleared on its first tick (a load keeps it as given),
        // and the loaded `PortalCooldown` counts down.
        if let Some(raw) = self.persist.raw.get_mut(&c.id) {
            horizon_client::entity_nbt::count_down_portal_cooldown(raw);
            horizon_client::entity_nbt::clear_positive_fire(raw);
        }
        self.tick_potion_cloud_fluids(c);
        c.age = c.age.wrapping_add(1);
        let Some(potion) = c.potion.as_mut() else {
            return true;
        };
        if c.duration != -1 && c.age.wrapping_sub(potion.settings.wait_time) >= c.duration {
            return false;
        }
        let waiting = c.age < potion.settings.wait_time;
        let (cloud_particle, _) = self.resolved_cloud_particle(potion, c.at);
        cloud_client_tick(
            &mut self.particles,
            c.at,
            c.radius,
            waiting,
            &cloud_particle,
        );
        if waiting {
            return true;
        }
        if potion.radius_per_tick != 0.0 {
            c.radius += potion.radius_per_tick;
            if c.radius < 0.5 {
                return false;
            }
            c.radius = c.radius.clamp(0.0, 32.0);
        }
        if c.age % 5 != 0 {
            return true;
        }
        potion.victims.retain(|(_, until)| c.age < *until);
        if potion.effects.is_empty() {
            potion.victims.clear();
            return true;
        }
        let r = f64::from(c.radius);
        let area = Aabb::new(
            Vec3::new(c.at[0] - r, c.at[1], c.at[2] - r),
            Vec3::new(c.at[0] + r, c.at[1] + 0.5, c.at[2] + r),
        );
        let effects = potion.effects.clone();
        // An owner that was not in place at load resolves now, as vanilla's
        // `EntityReference` does at each `getOwner`.
        if potion.owner.is_none()
            && potion.guest.is_none()
            && let Some(uuid) = potion.owner_uuid
        {
            let (owner, guest) = self.resolve_cloud_owner(uuid);
            potion.owner = owner;
            potion.guest = guest;
        }
        let mut inside = Vec::new();
        // Players are taken like the mobs below: only when at least one of
        // the cloud's effects can affect them
        // (`allEffects.stream().anyMatch(entity::canBeAffected)`), so a
        // player none can affect neither becomes a victim nor uses up its
        // radius. A guest is asked as itself, as `cloud_affect` asks.
        for p in players.iter().filter(|p| p.bounds.intersects(area)) {
            let mut affected = false;
            self.as_fight_player(p.who, |g| {
                affected = effects
                    .iter()
                    .any(|(id, ..)| g.can_be_affected(None, "minecraft:player", id));
            });
            if affected {
                inside.push((Victim::Player(p.who), p.position.x, p.position.z));
            }
        }
        let waits = first_mob.is_some_and(|first| first < c.join)
            && !self.cloud_dose_needs_mods(&potion.effects);
        let hurts =
            (effects.iter()).any(|(id, ..)| matches!(*id, "instant_damage" | "instant_health"));
        let mut nbt = None;
        if hurts {
            nbt = self.predicate_nbt(|g| {
                let uuid = g.uuid_for(c.id);
                let mut nbt = g.cloud_compound(c, uuid);
                g.put_mob_passengers(&mut nbt, c.id);
                Some(nbt)
            });
        }
        if waits {
            // A mob joined before this cloud: its mob doses wait for their place in the
            // mob loop. The players' are given here, as `ServerPlayer.doTick` runs
            // before the level's entities.
            self.potions.cloud_doses.due.push((c.join, area));
            self.potions
                .cloud_doses
                .nbt
                .extend(nbt.clone().map(|nbt| (c.join, nbt)));
        } else {
            // Only mobs that at least one of the cloud's effects can affect are
            // taken (`cloud_mob_candidates`), so the others neither become
            // victims nor use up its radius.
            for (mob, x, z) in self.cloud_mob_candidates(&effects, area) {
                inside.push((Victim::Mob(mob), x, z));
            }
        }
        for (victim, x, z) in inside {
            if !admit(c, victim, x, z) {
                continue;
            }
            let Some(p) = c.potion.as_ref() else {
                break;
            };
            let looks = (&p.hidden[..], &p.ambient[..], p.settings.duration_scale);
            self.cloud_affect(
                victim,
                &p.effects,
                looks,
                c.at,
                &p.source,
                (p.owner, p.guest),
                live_nbt(nbt.as_ref(), c),
            );
            if !used(c) {
                return false;
            }
        }
        true
    }
    /// Whether a mod would lose a decision or a notice if this cloud's mob doses waited for
    /// their place in the mob loop. The loop's doses check the vanilla tags and tell a mod's
    /// `onEffectAdded`/`onEffectStarted` after it, while `cloud_affect` asks
    /// `mob_effect_applicable` and tells the start before the mob's next tick; a cloud whose
    /// doses need either keeps them here, before the mobs, as it did before #12183.
    fn cloud_dose_needs_mods(&self, effects: &[(&'static str, i32, i32)]) -> bool {
        use mod_api::HookId;
        if mod_api::__private::listened(HookId::MobEffectApplicable) {
            return true;
        }
        // `onEffectAdded`/`onEffectStarted` are told for a content mod's effect alone.
        (mod_api::__private::listened(HookId::OnEffectAdded)
            || mod_api::__private::listened(HookId::MobEffectAdded))
            && effects.iter().any(|(id, ..)| {
                brewing::effect(id).is_some_and(|def| def.index >= brewing::EFFECTS.len())
            })
    }
    /// `Creeper.spawnLingeringCloud`: an `AreaEffectCloud` of radius 2.5, wait time 10, duration 300,
    /// shrinking by `-radius / duration` a tick and by 0.5 for each entity it affects, applying
    /// the creeper's effects at 0.25 of their remaining duration.
    pub(super) fn spawn_creeper_cloud(
        &mut self,
        at: [f64; 3],
        effects: Vec<(&'static str, i32, i32)>,
        hidden: Vec<&'static str>,
        ambient: Vec<&'static str>,
        color: u32,
    ) {
        let id = self.take_entity_id();
        self.breath_clouds.push(Breath {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            at,
            motion: [0.0; 3],
            radius: 2.5,
            age: 0,
            duration: 300,
            from_dragon: false,
            victims: Vec::new(),
            potion: Some(PotionCloud {
                settings: CloudSettings::lingering(),
                effects,
                hidden,
                ambient,
                radius_per_tick: -2.5 / 300.0,
                color,
                custom_particle: None,
                victims: Vec::new(),
                source: Text::translate("entity.minecraft.area_effect_cloud", &[]),
                owner: None,
                guest: None,
                owner_uuid: None,
                has_custom_color: false,
                custom_name: None,
            }),
        });
    }
    /// What a cloud puts on one entity: instant effects at half strength
    /// (`applyInstantaneousEffect` with 0.5), the others at the cloud's duration
    /// scale (`PotionContents.forEachEffect`). This is the path outside the mob
    /// loop, where the mod hooks can be asked; the loop's own doses use the
    /// vanilla tag checks (`affect_mob`) and tell their hooks after it.
    pub(in crate::game) fn cloud_affect(
        &mut self,
        victim: Victim,
        effects: &[(&'static str, i32, i32)],
        (hidden, ambient, duration_scale): (&[&'static str], &[&'static str], f32),
        at: [f64; 3],
        source: &Text,
        (owner, guest): (Option<Who>, Option<u32>),
        nbt: Option<std::sync::Arc<Tag>>,
    ) {
        // `indirectMagic(cloud, owner)` names its owner in the death message,
        // else the cloud.
        let mut cloud_owner = self.potion_owner(owner, guest);
        cloud_owner.name.get_or_insert_with(|| source.clone());
        let mut attack = self.attack_of(cloud_owner.entity);
        attack.direct_nbt = nbt;
        // MobEffectInstance.withScaledDuration: floor(duration * scale), at least 1; an infinite
        // effect stays infinite.
        let scaled = |duration| horizon_client::effects::scaled_duration(duration, duration_scale);
        match victim {
            Victim::Player(who) => self.as_fight_player(who, |g| {
                for (id, duration, amp) in effects {
                    let Some(e) = brewing::effect(id) else {
                        continue;
                    };
                    if e.instant {
                        if let Some(a) = horizon_client::effects::instant(id, *amp, 0.5) {
                            g.with_attack(attack.clone(), |g| {
                                g.apply_indirect_effect_action(
                                    a,
                                    &cloud_owner,
                                    Vec3::new(at[0], at[1], at[2]),
                                );
                            });
                        }
                    } else {
                        let mut instance = EffectInstance::new(e.id, scaled(*duration), *amp);
                        instance.visible = !hidden.contains(id);
                        instance.ambient = ambient.contains(id);
                        g.add_player_effect(instance);
                    }
                }
            }),
            Victim::Mob(mob) => {
                let Some(i) = self.mobs.iter().position(|m| m.id == mob) else {
                    return;
                };
                // Undead invert healing and harming.
                let tags = &world_stations!(self).enchantments.entity_tags;
                let inverted = tags
                    .get("minecraft:inverted_healing_and_harm")
                    .is_some_and(|t| t.contains(&self.mobs[i].kind.id));
                for (id, duration, amp) in effects {
                    // Resolved before the mob borrow below: the exact acting
                    // player's UUID for a player-owned cloud.
                    let credit_uuid = (owner == Some(Who::Player))
                        .then(|| self.player_uuid_of(guest))
                        .flatten();
                    // A mod's `onEffectAdded` may have changed the mobs.
                    let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) else {
                        return;
                    };
                    match *id {
                        "instant_damage" | "instant_health" => {
                            let amount = |base: i32| {
                                (0.5 * f64::from(base.wrapping_shl(*amp as u32)) + 0.5) as i32
                                    as f32
                            };
                            if (*id == "instant_damage") != inverted {
                                // HealOrHarmMobEffect.applyInstantaneousEffect: indirectMagic(cloud, owner).
                                let source = Damage::indirect_magic(owner, at);
                                let pending = super::mace::swap_dealt_stats(m, (0, 0));
                                let hurt = m.damage_by(
                                    crate::game::entity::damage_level_of!(self, &attack),
                                    amount(6),
                                    source,
                                    "minecraft:area_effect_cloud",
                                );
                                let dealt = super::mace::swap_dealt_stats(m, pending);
                                if hurt
                                    && owner == Some(Who::Player)
                                    && let Some(uuid) = credit_uuid
                                {
                                    // The exact acting player stands in the
                                    // mob's own reference too, as
                                    // `remember_mob_player_credit` leaves it,
                                    // so a conversion copies the player, not
                                    // a placeholder.
                                    m.ai.name_player_hit(uuid);
                                }
                                self.settle_creaking_hurt(mob);
                                if hurt
                                    && owner == Some(Who::Player)
                                    && let Some(uuid) = credit_uuid
                                {
                                    self.last_hurt_by_player
                                        .insert(mob, PlayerCredit(ints_uuid(uuid)));
                                }
                                // What the mob's Resistance and absorption took goes to the
                                // cloud's owner, as a projectile's does.
                                if owner == Some(Who::Player) {
                                    self.award_shot_stats(guest, dealt);
                                }
                            } else {
                                m.heal(&self.loop_context, amount(4));
                            }
                        }
                        _ if brewing::effect(id).is_some_and(|d| d.instant) => {
                            // `AreaEffectCloud.serverTick` branches on
                            // `MobEffect.isInstantaneous` for mobs too:
                            // saturation (which eats for a player only) and a
                            // custom instantaneous effect apply once instead
                            // of landing as a timed effect, and neither does
                            // anything to a mob here.
                        }
                        _ => {
                            // `LivingEntity.addEffect` refuses what the mob
                            // cannot be affected by: the borrow ends before
                            // the hook asks, and the mob is found again.
                            let kind = m.kind.id.clone();
                            if !m.refuses_every_effect()
                                && self.can_be_affected(Some(mob as i32), &kind, id)
                                && let Some(name) = mob_effect_id(id)
                            {
                                let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) else {
                                    return;
                                };
                                let new = !m.has_effect(name);
                                let at = [m.position.x, m.position.y, m.position.z];
                                m.add_effect_with(
                                    name,
                                    scaled(*duration),
                                    *amp,
                                    ambient.contains(id),
                                    !hidden.contains(id),
                                );
                                // MobEffect.onEffectAdded, as for an arrow's effects.
                                if new
                                    && m.has_effect(name)
                                    && let Some(sound) = sound_on_added(name)
                                {
                                    self.audio.play(sound, Some(at), 1.0, 1.0);
                                }
                                self.mod_effect_added(name, Some(mob as i32), *amp, new);
                                self.effect_added_detail(
                                    name,
                                    Some(mob as i32),
                                    *amp,
                                    scaled(*duration),
                                    new,
                                    "unknown",
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
