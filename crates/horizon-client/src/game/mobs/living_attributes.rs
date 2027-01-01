//! The item and enchantment modifiers of the live attribute maps of mobs, armor
//! stands and the dragon (`LivingEntity.collectEquipmentChanges`). The map and the NBT are in
//! `horizon_client::living_attributes`.
use super::Game;
use super::commands::Target;
use horizon_client::mobs::{
    Mob,
    finalize::{self, Attr, Op},
};
use horizon_items::{enchant::Enchantments, items::Items};
use horizon_world::attributes::{
    AttributeError, Instance, Modifier, Observer, Operation,
    entity::{AttributeId, Catalog},
};
use std::convert::Infallible;
use std::sync::Arc;

/// What a stand's own move reads of its attributes (`ArmorStand::tick_move_looking`).
const MOVE_ATTRIBUTES: [&str; 4] = [
    "minecraft:gravity",
    "minecraft:bounciness",
    "minecraft:air_drag_modifier",
    "minecraft:movement_efficiency",
];

/// One mob's `collectEquipmentChanges`: each slot whose stack is not the one
/// the map holds swaps the old stack's attribute modifiers for the new one's,
/// full stacks with their components compared, as the tick's pass and a write
/// both run it. The map is taken out so the seed can read the mob.
pub(in crate::game) fn collect_equipment(
    catalog: &Arc<Catalog>,
    items: &Items,
    enchantments: &Enchantments,
    m: &mut Mob,
) {
    horizon_client::mobs::armor::restore_operations(m);
    horizon_client::mobs::armor::prepare(m, catalog);
    // A loot-equipped piece's enchantments are in the gear store only.
    let worn = finalize::worn_equipment(m);
    let mut live = std::mem::take(&mut m.extra.live);
    let seed = || {
        horizon_client::entity_nbt::attribute_entries(m)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect()
    };
    let changed = live.collect_equipment_changes(
        catalog,
        &m.kind.id,
        worn.as_ref().unwrap_or(&m.extra.equipment),
        items,
        enchantments,
        seed,
    );
    m.extra.live = live;
    if let Ok(change) = &changed
        && change.changed
    {
        horizon_client::mobs::armor::equipment_changed(m, catalog, change.absorption);
    }
    warn_failed(m.id, &m.kind.id, changed);
}

/// What a read of a mob's attribute with its gear needs from the level.
pub(in crate::game) struct AttributeReads<'a> {
    pub catalog: &'a Arc<Catalog>,
    pub items: &'a Items,
    pub enchantments: &'a horizon_client::enchant::Enchantments,
}

impl Game<'_> {
    pub(in crate::game) fn attribute_reads(&self) -> AttributeReads<'_> {
        AttributeReads {
            catalog: &self.motion.attributes,
            items: world_items!(self),
            enchantments: &self.stations().enchantments,
        }
    }
}

/// A scratch instance's edits: nothing watches them.
struct Scratch;
impl Observer for Scratch {
    type Error = Infallible;
    fn dirty(&mut self, _: &mut Instance) -> Result<(), Infallible> {
        Ok(())
    }
}

/// `getAttributeValue(EXPLOSION_KNOCKBACK_RESISTANCE)` of a mob, as
/// `ServerExplosion.hurtEntities` reads it to take that share off the push.
///
/// The mob's own instance answers first: a sulfur cube's body map (its
/// archetype's modifiers and `/attribute`'s writes, `SulfurCube.collectEquipmentChanges`),
/// else the live map (the type's base, the save or summon's `attributes`,
/// `/attribute`, a mod's modifiers and the gear's own `attribute_modifiers`).
/// The gear's enchantment `minecraft:attributes` effects (Blast Protection,
/// +0.15 a level on each armor piece) go in as `collectEquipmentChanges`
/// puts them, one modifier per slot, each replacing one of its id. A mob
/// whose live map is not built and holds nothing of it costs no map.
pub(in crate::game) fn explosion_knockback_resistance(cx: &AttributeReads<'_>, m: &Mob) -> f64 {
    const NAME: &str = "minecraft:explosion_knockback_resistance";
    let Some(key) = cx.catalog.id(NAME) else {
        return 0.0;
    };
    let definition = cx.catalog.attribute(key).definition;
    let default = || {
        let base = cx
            .catalog
            .default_base(&m.kind.id, key)
            .unwrap_or(definition.default_value());
        let mut instance = Instance::new(definition);
        let _ = instance.set_base_value(base, &mut Scratch);
        instance
    };
    let sulfur_cube = m.species() == horizon_client::mobs::Species::SulfurCube;
    let own = if sulfur_cube {
        m.extra
            .armor_attributes
            .as_deref()
            .and_then(|map| map.instance(key))
    } else {
        let live = &m.extra.live;
        if live.built().is_none() && live.unbuilt_names(NAME) {
            // Builds the map the read keeps, from the entries that name it.
            let _ = live.read(
                cx.catalog,
                &m.kind.id,
                NAME,
                horizon_world::attribute_map::ValueKind::Computed,
                || {
                    horizon_client::entity_nbt::attribute_entries(m)
                        .into_iter()
                        .map(|(_, e)| e)
                        .collect()
                },
            );
        }
        live.built().and_then(|map| {
            let handle = map.lookup(Some(&map.key(NAME)?))?;
            map.instance(&handle).ok()
        })
    };
    // The live map's modifiers from the gear it last collected: the current
    // gear's replace them below, so a stack a setter changed since counts once.
    let stale = if sulfur_cube {
        Vec::new()
    } else {
        m.extra.live.worn_modifier_ids(NAME, cx.items)
    };
    let gear = finalize::equipment_modifiers(m, NAME, cx.items, cx.enchantments);
    if gear.is_empty() && stale.is_empty() {
        return own.map_or_else(|| default().value(), Instance::value);
    }
    let mut worn = own.cloned().unwrap_or_else(default);
    for id in &stale {
        let _ = worn.remove(id, &mut Scratch);
    }
    for (id, amount, op) in gear {
        let operation = match op {
            Op::AddValue => Operation::AddValue,
            Op::AddMultipliedBase => Operation::AddMultipliedBase,
            Op::AddMultipliedTotal => Operation::AddMultipliedTotal,
        };
        let _ = worn.remove(&id, &mut Scratch);
        if let Ok(modifier) = Modifier::new(&id, amount, operation) {
            let _ = worn.add_transient(modifier, &mut Scratch);
        }
    }
    worn.value()
}

/// The attribute `name` when it is one a mob keeps itself: `finalize`'s store,
/// which its gameplay reads and its save writes, for the attributes its type has.
fn own_attribute(m: &Mob, name: &str) -> Option<Attr> {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    finalize::command_attr(short).filter(|a| finalize::default_value(m, *a).is_some())
}

/// `write` on one of the mob's own attributes. A lower max health marks the attribute dirty;
/// the mob's next tick cuts its health (`LivingEntity.refreshDirtyAttributes`, `finalize::refresh`).
fn write_own_attribute(m: &mut Mob, a: Attr, write: AttributeWrite) -> bool {
    write.apply_to_mob(m, a)
}

/// An attribute write on a mob that is in no level yet (`finalize_spawn`'s
/// lent mob), then its equipment's modifiers collected again, as
/// `Game::write_attribute` does for a joined one. Only the attributes the mob
/// keeps itself take it: the rest live in maps the level keeps per joined
/// entity. None for another attribute, `Some(false)` when an add finds the id
/// taken or a remove finds none.
pub(in crate::game) fn write_unspawned_attribute(
    catalog: &Arc<Catalog>,
    items: &Items,
    enchantments: &Enchantments,
    m: &mut Mob,
    name: &str,
    write: AttributeWrite,
) -> Option<bool> {
    let done = write_own_attribute(m, own_attribute(m, name)?, write);
    collect_equipment(catalog, items, enchantments, m);
    Some(done)
}

impl Game<'_> {
    /// `LivingEntity.tick`'s `detectEquipmentUpdates` for the armor stand at `index`: before its
    /// move, which reads the attributes, and again with the other entities' pass.
    pub(in crate::game) fn collect_stand_equipment(&mut self, index: usize) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        // Looked at without a `&mut`, which the list counts as a touch: most stands wear
        // nothing and never did.
        let stand = &self.armor_stands[index];
        if stand.equipment.is_empty() && !stand.live.has_worn() {
            return;
        }
        let items = world_items!(self);
        let enchantments = &*world_stations!(self).enchantments;
        let a = &mut self.armor_stands[index];
        let changed = a.live.collect_equipment_changes(
            &self.motion.attributes,
            "minecraft:armor_stand",
            &a.equipment,
            items,
            enchantments,
            Vec::new,
        );
        warn_failed(a.id, "minecraft:armor_stand", changed);
    }

    /// `LivingEntity.tick`'s `collectEquipmentChanges` for what the server
    /// simulates besides players: each slot whose item is not the one the map
    /// holds swaps the old item's attribute modifiers for the new one's. An
    /// entity that changed nothing costs a compare of its eight slots, and
    /// one that wears nothing and never wore anything is skipped outright.
    pub(super) fn tick_equipment_attributes(&mut self) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        for index in 0..self.armor_stands.len() {
            self.collect_stand_equipment(index);
        }
        let catalog = self.motion.attributes.clone();
        let items = world_items!(self);
        let enchantments = &*world_stations!(self).enchantments;
        for m in self.mobs.iter_mut().filter(|m| !m.removed) {
            if m.extra.equipment.is_empty() && !m.extra.live.has_worn() {
                continue;
            }
            collect_equipment(&catalog, items, enchantments, m);
            finalize::refresh_dirty_absorption(m);
        }
        for d in self.dragon.iter_mut() {
            if d.equipment.is_empty() && !d.live.has_worn() {
                continue;
            }
            let changed = d.live.collect_equipment_changes(
                &catalog,
                "minecraft:ender_dragon",
                &d.equipment,
                items,
                enchantments,
                Vec::new,
            );
            warn_failed(d.id, "minecraft:ender_dragon", changed);
        }
    }

    /// Builds the live map of every stand with a saved or written attribute of
    /// [`MOVE_ATTRIBUTES`] that no map holds yet, before the stands tick: a
    /// stand's fall reads `LivingEntity.getDefaultGravity` (the
    /// `minecraft:gravity` attribute) from its first tick, not the 0.08 a
    /// mapless stand answers, and its bounce and block speed read the others.
    /// The stands tick before the equipment pass, which then reuses the built
    /// maps. A built map is kept, so a stand that names none costs one check,
    /// looked at without a `&mut` (which the list counts as a touch).
    pub(in crate::game) fn build_stand_gravity_maps(&self) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        let catalog = self.motion.attributes.clone();
        for a in &self.armor_stands {
            if a.live.built().is_none()
                && MOVE_ATTRIBUTES
                    .iter()
                    .any(|name| a.live.unbuilt_names(name))
            {
                let _ = a.live.read(
                    &catalog,
                    "minecraft:armor_stand",
                    "minecraft:gravity",
                    horizon_world::attribute_map::ValueKind::Computed,
                    Vec::new,
                );
            }
        }
    }

    /// `collectEquipmentChanges` of a mob lent out of the game for its own tick.
    pub(super) fn collect_worn(&self, m: &mut Mob) {
        if m.has_gear() {
            let AttributeReads {
                catalog,
                items,
                enchantments,
            } = self.attribute_reads();
            collect_equipment(catalog, items, enchantments, m);
            finalize::refresh_dirty_absorption(m);
        }
    }

    /// `collectEquipmentChanges` of the mob `id` right away: equipment a mod
    /// wrote through a handle takes its attribute modifiers on the live map
    /// at once — its armor and the reads of arismoko/horizon#940 — not at the tick's pass.
    /// The tick's own pass remains the safety net for the other writers.
    pub(super) fn collect_mob_equipment_attributes(&mut self, id: u32) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        let catalog = self.motion.attributes.clone();
        let items = world_items!(self);
        let enchantments = &*world_stations!(self).enchantments;
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id && !m.removed) else {
            return;
        };
        collect_equipment(&catalog, items, enchantments, m);
    }
}

/// An item modifier the map refused (a bad modifier id) is logged, naming the
/// entity, instead of being lost.
fn warn_failed(
    id: u32,
    kind: &str,
    result: horizon_client::Result<horizon_client::living_attributes::EquipmentChanges>,
) {
    if let Err(error) = result {
        log::warn!("equipment attributes of {kind} {id}: {error}");
    }
}

/// One attribute write: the one path of `/attribute` (`AttributeCommand`'s
/// `base set`, `base reset`, `modifier add` and `modifier remove`) and the mod
/// API's `LivingRef` writes, through `Game::write_attribute`.
#[derive(Clone)]
pub(in crate::game) enum AttributeWrite {
    /// `addTransientModifier` or `addPermanentModifier`, refused when the id
    /// is taken; with `replace`, the modifier with that id goes first
    /// (`addOrUpdateTransientModifier`, `addOrReplacePermanentModifier`).
    Add {
        modifier: Modifier,
        permanent: bool,
        replace: bool,
    },
    /// `removeModifier`.
    Remove(String),
    /// `setBaseValue`.
    Base(f64),
    /// `setBaseValue` of the entity type's default.
    ResetBase,
}

impl AttributeWrite {
    /// An add of the modifier `id`, or None for an id `Modifier` refuses.
    pub(in crate::game) fn add(
        id: &str,
        amount: f64,
        operation: Operation,
        permanent: bool,
        replace: bool,
    ) -> Option<Self> {
        Some(Self::Add {
            modifier: Modifier::new(id, amount, operation).ok()?,
            permanent,
            replace,
        })
    }

    /// The write on an instance, whose type's default base is `default`:
    /// false when an add finds the id taken or a remove finds nothing.
    fn apply<O: Observer<Error = Infallible>>(
        self,
        value: &mut Instance,
        observer: &mut O,
        default: f64,
    ) -> Result<bool, AttributeError<Infallible>> {
        match self {
            Self::Add {
                modifier,
                permanent,
                replace,
            } => {
                if value.modifier(modifier.id()).is_some() {
                    if !replace {
                        return Ok(false);
                    }
                    value.remove(modifier.id(), observer)?;
                }
                if permanent {
                    value.add_permanent(modifier, observer)?;
                } else {
                    value.add_transient(modifier, observer)?;
                }
                Ok(true)
            }
            Self::Remove(id) => value.remove(&id, observer),
            Self::Base(base) => {
                value.set_base_value(base, observer)?;
                Ok(true)
            }
            Self::ResetBase => {
                value.set_base_value(default, observer)?;
                Ok(true)
            }
        }
    }

    /// The write on one of the attributes a mob's gameplay reads from
    /// `finalize`, which saves its bases and permanent modifiers.
    fn apply_to_mob(self, m: &mut Mob, a: Attr) -> bool {
        let taken = |m: &Mob, id: &str| {
            finalize::has_modifier(m, a, id)
                || finalize::has_transient_modifier(m, a, id)
                || (id == "minecraft:baby" && finalize::transient(m, a).is_some())
        };
        let remove = |m: &mut Mob, id: &str| {
            if id == "minecraft:baby" && finalize::transient(m, a).is_some() {
                m.extra
                    .attributes
                    .get_or_insert_default()
                    .baby_speed_removed = true;
            }
            finalize::remove_modifier(m, a, id);
        };
        match self {
            Self::Add {
                modifier,
                permanent,
                replace,
            } => {
                let id = modifier.id();
                if taken(m, id) {
                    if !replace {
                        return false;
                    }
                    remove(m, id);
                }
                let op = match modifier.operation() {
                    Operation::AddValue => Op::AddValue,
                    Operation::AddMultipliedBase => Op::AddMultipliedBase,
                    Operation::AddMultipliedTotal => Op::AddMultipliedTotal,
                };
                if permanent {
                    finalize::add_modifier(m, a, id.to_owned(), modifier.amount(), op);
                } else {
                    finalize::add_transient_modifier(m, a, id, modifier.amount(), op);
                }
                true
            }
            Self::Remove(id) => {
                let had = taken(m, &id);
                if had {
                    remove(m, &id);
                }
                had
            }
            Self::Base(base) => {
                finalize::set_base(m, a, base);
                true
            }
            Self::ResetBase => {
                let default = finalize::default_value(m, a).unwrap_or_default();
                // Vanilla `resetBaseValue` touches only an existing
                // instance: with no stored base or modifier for the
                // attribute, nothing is recorded (and nothing saves).
                let recorded = m.extra.attributes.as_ref().is_some_and(|s| {
                    s.bases.iter().any(|(x, _)| *x == a) || s.modifiers.iter().any(|x| x.attr == a)
                });
                if recorded {
                    finalize::set_base(m, a, default);
                }
                true
            }
        }
    }

    /// What a live map keeps of the transient modifiers written to it after
    /// this write: the added one, or None to forget the id.
    fn transient_record(&self) -> Option<(&str, Option<Modifier>)> {
        match self {
            Self::Add {
                modifier,
                permanent,
                ..
            } => Some((modifier.id(), (!permanent).then(|| modifier.clone()))),
            Self::Remove(id) => Some((id, None)),
            Self::Base(_) | Self::ResetBase => None,
        }
    }
}

impl Game<'_> {
    /// Applies `write` to the attribute `name` of `t` on the record that the
    /// entity's gameplay and its clients' attribute sync read:
    /// - a player's (or a guest's, in its turn) own attribute map;
    /// - for a mob, `finalize`'s store for the nine attributes its behavior
    ///   reads there (so it moves and hits by them at once); for its armor and
    ///   toughness its armor map (`mobs/armor.rs`); for the rest, as for an
    ///   armor stand, its generic map (`cmds.attributes`), which the sync sends.
    ///
    /// A mob's and a stand's live map (`living_attributes`, which the mod
    /// API's reads and the save use) takes the same write and keeps it
    /// through a rebuild. A lower max health cuts a mob's or a player's
    /// health and a lowered max absorption clamps the absorption amount at
    /// the entity's next tick (`LivingEntity.onAttributeUpdated` via
    /// `refreshDirtyAttributes`), so a maximum lowered and raised again
    /// within a tick costs nothing.
    ///
    /// None when the entity has no such attribute or takes no attribute writes
    /// (the dragon, as `/attribute` refuses it); `Some(false)` when an add
    /// finds the id taken or a remove finds none.
    pub(in crate::game) fn write_attribute(
        &mut self,
        t: Target,
        name: &str,
        write: AttributeWrite,
    ) -> Option<bool> {
        let done = self.apply_attribute_write(t, name, write)?;
        if done
            && name == "minecraft:max_absorption"
            && let Target::Mob(id) = t
            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id && !m.removed)
        {
            finalize::mark_max_absorption_dirty(m);
        }
        // A finalize write drops the mob's live map (its seed changed), which
        // takes the equipment's modifiers with it: collect them again at
        // once, so the next read — a hit's armor, the attribute sync — sees
        // them (arismoko/horizon#941).
        if let Target::Mob(id) = t {
            self.collect_mob_equipment_attributes(id);
        }
        Some(done)
    }

    fn apply_attribute_write(
        &mut self,
        t: Target,
        name: &str,
        write: AttributeWrite,
    ) -> Option<bool> {
        let catalog = self.motion.attributes.clone();
        let id = catalog.id(name)?;
        let default = match write {
            AttributeWrite::ResetBase => catalog.default_base(&self.target_type(t), id)?,
            _ => 0.0,
        };
        match t {
            Target::Player | Target::Guest(_) => self
                .for_player(t, |g| {
                    let live = &mut g.player.as_mut()?.attributes;
                    let key = live.key(name)?;
                    // Vanilla `resetBaseValue` creates nothing: an absent
                    // instance makes the reset a successful no-op.
                    if matches!(write, AttributeWrite::ResetBase)
                        && !live.instances().any(|(_, k, _)| k.name() == name)
                    {
                        return Some(true);
                    }
                    let handle = live.get_instance(Some(key)).ok()??;
                    live.edit(&handle, |value, observer| {
                        write.apply(value, observer, default)
                    })
                    .ok()
                })
                .flatten(),
            Target::Mob(mob) => {
                if self.sulfur_archetype_attribute(t, name) {
                    let done = self.write_generic_attribute(t, name, id, write.clone(), default)?;
                    // The body's map owns the command value, while bodiless physics
                    // reads the base and permanent modifiers from finalize's cache.
                    if done && name == "minecraft:knockback_resistance" {
                        let m = self.mobs.iter_mut().find(|m| m.id == mob && !m.removed)?;
                        // Admission belongs to the body's map. Its archetype changes can
                        // remove an ID without touching finalize's mirror, so an accepted
                        // add replaces any stale copy there rather than being refused twice.
                        let mirror = match write {
                            AttributeWrite::Add {
                                modifier,
                                permanent,
                                ..
                            } => AttributeWrite::Add {
                                modifier,
                                permanent,
                                replace: true,
                            },
                            other => other,
                        };
                        write_own_attribute(m, Attr::KnockbackResistance, mirror);
                    }
                    return Some(done);
                }
                let m = self.mobs.iter_mut().find(|m| m.id == mob && !m.removed)?;
                if let Some(a) = own_attribute(m, name) {
                    return Some(write_own_attribute(m, a, write));
                }
                let done = self.write_generic_attribute(t, name, id, write.clone(), default)?;
                // Armor's load keeps its base and permanent modifiers in
                // finalize's store too (a sulfur cube's own map keeps its
                // own), so the command's accepted write lands there as well:
                // a stale copy would seed a rebuilt live map and resurrect.
                if done
                    && name == "minecraft:armor"
                    && let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob && !m.removed)
                    && m.species() != horizon_client::mobs::Species::SulfurCube
                {
                    let mirror = match write {
                        AttributeWrite::Add {
                            modifier,
                            permanent,
                            ..
                        } => AttributeWrite::Add {
                            modifier,
                            permanent,
                            replace: true,
                        },
                        other => other,
                    };
                    write_own_attribute(m, Attr::Armor, mirror);
                }
                Some(done)
            }
            Target::Stand(_) => self.write_generic_attribute(t, name, id, write, default),
            _ => None,
        }
    }

    fn write_generic_attribute(
        &mut self,
        t: Target,
        name: &str,
        id: AttributeId,
        write: AttributeWrite,
        default: f64,
    ) -> Option<bool> {
        // Vanilla `resetBaseValue` touches only an existing instance:
        // with none in the generic map or the live map's loaded entries,
        // the reset succeeds but creates nothing (and so saves nothing).
        let reset_absent =
            matches!(write, AttributeWrite::ResetBase) && !self.live_has_instance(t, name);
        let map = self.generic_attributes(t, name)?;
        if !map.has(id) {
            return None;
        }
        if reset_absent && map.instance(id).is_none() {
            return Some(true);
        }
        let done = map
            .edit(id, |value, observer| {
                write.clone().apply(value, observer, default)
            })?
            .ok()?;
        if done {
            self.write_live_attributes(t, name, write, default);
        }
        Some(done)
    }

    /// Whether the target's live map already holds an instance of `name`
    /// (a loaded saved entry or a built one), without building it.
    fn live_has_instance(&self, t: Target, name: &str) -> bool {
        match t {
            Target::Stand(id) => self
                .armor_stands
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| a.live.has_instance(name)),
            Target::Mob(id) => self
                .mobs
                .iter()
                .find(|m| m.id == id && !m.removed)
                .is_some_and(|m| m.extra.live.has_instance(name)),
            _ => false,
        }
    }

    /// The same write on a mob's or a stand's live map: its base and
    /// permanent modifiers go to the map's saved entries, a transient modifier
    /// to its own list, so a rebuilt map has them again.
    pub(in crate::game) fn write_live_attributes(
        &mut self,
        t: Target,
        name: &str,
        write: AttributeWrite,
        default: f64,
    ) {
        let catalog = self.motion.attributes.clone();
        let (live, entity, seed) = match t {
            Target::Mob(id) => {
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id && !m.removed) else {
                    return;
                };
                // The seed is only read when the map is not built yet.
                let seed = if m.extra.live.built().is_none() {
                    horizon_client::entity_nbt::attribute_entries(m)
                        .into_iter()
                        .map(|(_, entry)| entry)
                        .collect()
                } else {
                    Vec::new()
                };
                (&mut m.extra.live, m.kind.id.clone(), seed)
            }
            Target::Stand(id) => {
                let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
                    return;
                };
                (&mut a.live, "minecraft:armor_stand".to_owned(), Vec::new())
            }
            _ => return,
        };
        // `AttributeMap.resetBaseValue`: an instance that was never created
        // stays absent (the reset is a no-op the command still reports as
        // success); creating one here would pack an entry vanilla's save
        // does not have.
        if matches!(write, AttributeWrite::ResetBase) {
            let has_instance = live.built().is_some_and(|map| {
                map.key(name)
                    .is_some_and(|key| map.lookup(Some(&key)).is_some())
            });
            if !has_instance
                && !live.holds(name)
                && !seed.iter().any(|e| {
                    horizon_client_core::nbt_value::text(e.get("id")).as_deref() == Some(name)
                })
            {
                return;
            }
        }
        let record = write.transient_record().map(|(id, m)| (id.to_owned(), m));
        let done = live
            .edit(
                &catalog,
                &entity,
                name,
                true,
                || seed,
                |value, observer| write.apply(value, observer, default),
            )
            .unwrap_or(false);
        if done && let Some((id, modifier)) = record {
            live.keep_transient(name, &id, modifier);
        }
    }
}

#[cfg(test)]
#[path = "living_attributes/tests.rs"]
mod tests;
