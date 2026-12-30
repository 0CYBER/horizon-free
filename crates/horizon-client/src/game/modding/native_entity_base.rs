//! One accessor for vanilla `Entity`'s shared base state (`Entity.saveWithoutId`):
//! `remainingFireTicks` (`Fire`), `isSilent` (`Silent`), `hasGlowingTag` (`Glowing`),
//! `isNoGravity` (`NoGravity`), and `permanentlyInvulnerable` (`Invulnerable`),
//! plus each kind's fire-immunity and never-burns rules.
//!
//! Every `Target` kind answers through [`Game::read_entity_base`] and
//! [`Game::update_entity_base`], so `None`/`false` on the public `EntityRef`
//! methods means only a stale handle, a non-finite input, wrong-side access, or
//! a write to a multipart sub-entity (`EnderDragonPart`) that has no record of
//! its own.
use super::{Game, commands::Target};
use horizon_client::projectiles::ProjectileKind;
use horizon_core::nbt::{JavaString, Tag};
use std::sync::LazyLock;

/// The five vanilla `Entity` base-state values kept per entity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::game) struct EntityBaseState {
    pub fire_ticks: i32,
    pub silent: bool,
    pub glowing: bool,
    pub no_gravity: bool,
    pub invulnerable: bool,
}

/// A read of an entity's base state together with its type's fire rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct EntityBaseRead {
    pub state: EntityBaseState,
    /// `EntityType.fireImmune()` (or for items, `!stack.canBeHurtBy(inFire)`).
    pub fire_immune: bool,
    /// Vanilla overrides `Entity.isOnFire()` to `false` on `WitherSkull` and
    /// `ShulkerBullet` even though their `EntityType` is not fire immune.
    pub never_burns: bool,
}

impl EntityBaseRead {
    /// `Entity.isOnFire`: not fire-immune, not overridden false, and burning.
    pub(super) fn is_on_fire(&self) -> bool {
        !self.fire_immune && !self.never_burns && self.state.fire_ticks > 0
    }
}

/// `Entity.remainingFireTicks` of a projectile. An arrow keeps its fire in its
/// own state (`Arrow::fire_ticks`, plus the shared fire flag `synced_fire`, which
/// `Entity.isOnFire` also honours), so a burning arrow reads as burning.
pub(super) fn projectile_fire_ticks(p: &crate::projectiles::Projectile) -> i32 {
    match p.arrow.as_deref() {
        Some(a) if a.fire_ticks <= 0 && a.synced_fire => 1,
        Some(a) => a.fire_ticks,
        None => p.fire_ticks,
    }
}

/// A write to an arrow's fire: only a changed value reaches its own state, so an update of
/// another field (no gravity, say) never turns the read value (1 for a flag-only arrow) into
/// the arrow's real countdown. Both of its fire fields follow the write.
fn write_arrow_fire(arrow: &mut crate::arrows::ArrowState, before: i32, after: i32) {
    if after != before {
        arrow.fire_ticks = after;
        arrow.synced_fire = after > 0;
    }
}

/// Fire behavior of built-in non-mob, non-item entity types (`EntityTypes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuiltinFireKind {
    Normal,
    /// Built with `EntityType.Builder.fireImmune()`: TNT, End Crystal,
    /// Ender Dragon, Area Effect Cloud.
    FireImmune,
    /// Not fire immune, but `isOnFire()` is overridden to `false`:
    /// Wither Skull and Shulker Bullet.
    NeverBurns,
}

impl BuiltinFireKind {
    fn from_type_id(kind: &str) -> Self {
        match kind {
            "minecraft:tnt"
            | "minecraft:end_crystal"
            | "minecraft:ender_dragon"
            | "minecraft:area_effect_cloud" => Self::FireImmune,
            "minecraft:wither_skull" | "minecraft:shulker_bullet" => Self::NeverBurns,
            _ => Self::Normal,
        }
    }

    fn from_projectile(kind: &ProjectileKind) -> Self {
        match kind {
            ProjectileKind::WitherSkull { .. } | ProjectileKind::ShulkerBullet { .. } => {
                Self::NeverBurns
            }
            _ => Self::Normal,
        }
    }

    fn fire_immune(self) -> bool {
        matches!(self, Self::FireImmune)
    }

    fn never_burns(self) -> bool {
        matches!(self, Self::NeverBurns)
    }
}

/// Which fields of [`EntityBaseState`] live in `persist.raw` for a given kind.
#[derive(Clone, Copy)]
struct RawMask {
    fire: bool,
    silent: bool,
    glowing: bool,
    no_gravity: bool,
    invulnerable: bool,
}

impl RawMask {
    const ALL: Self = Self {
        fire: true,
        silent: true,
        glowing: true,
        no_gravity: true,
        invulnerable: true,
    };

    /// Whether a masked field differs between the two.
    fn changed(self, before: EntityBaseState, after: EntityBaseState) -> bool {
        (self.fire && before.fire_ticks != after.fire_ticks)
            || (self.silent && before.silent != after.silent)
            || (self.glowing && before.glowing != after.glowing)
            || (self.no_gravity && before.no_gravity != after.no_gravity)
            || (self.invulnerable && before.invulnerable != after.invulnerable)
    }
}

fn raw_keys() -> (
    &'static JavaString,
    &'static JavaString,
    &'static JavaString,
    &'static JavaString,
    &'static JavaString,
) {
    static FIRE: LazyLock<JavaString> = LazyLock::new(|| "Fire".into());
    static SILENT: LazyLock<JavaString> = LazyLock::new(|| "Silent".into());
    static GLOWING: LazyLock<JavaString> = LazyLock::new(|| "Glowing".into());
    static NO_GRAVITY: LazyLock<JavaString> = LazyLock::new(|| "NoGravity".into());
    static INVULNERABLE: LazyLock<JavaString> = LazyLock::new(|| "Invulnerable".into());
    (&FIRE, &SILENT, &GLOWING, &NO_GRAVITY, &INVULNERABLE)
}

/// The base state a saved compound holds.
fn base_from_tag(tag: Option<&Tag>) -> EntityBaseState {
    let (fire, silent, glowing, no_gravity, invulnerable) = raw_keys();
    let Some(Tag::Compound(map)) = tag else {
        return EntityBaseState::default();
    };
    let flag =
        |key: &JavaString| horizon_client::save::number(map.get(key)).is_some_and(|v| v as i8 != 0);
    EntityBaseState {
        // `getShortOr`: a wider number wraps as `/data` and the save write it.
        fire_ticks: map
            .get(fire)
            .and_then(horizon_client::nbt_path::short_value)
            .map_or(0, i32::from),
        silent: flag(silent),
        glowing: flag(glowing),
        no_gravity: flag(no_gravity),
        invulnerable: flag(invulnerable),
    }
}

/// Writes the masked fields that differ into a saved compound.
fn write_base_diff(tag: &mut Tag, before: EntityBaseState, after: EntityBaseState, mask: RawMask) {
    let (fire, silent, glowing, no_gravity, invulnerable) = raw_keys();
    if !matches!(tag, Tag::Compound(_)) {
        *tag = Tag::Compound(Default::default());
    }
    let Tag::Compound(compound) = tag else {
        return;
    };
    if mask.fire && before.fire_ticks != after.fire_ticks {
        let clamped = after
            .fire_ticks
            .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        compound.insert(fire.clone(), Tag::Short(clamped));
    }
    if mask.invulnerable && before.invulnerable != after.invulnerable {
        compound.insert(
            invulnerable.clone(),
            Tag::Byte(i8::from(after.invulnerable)),
        );
    }
    for (enabled, key, old, new) in [
        (mask.silent, silent, before.silent, after.silent),
        (mask.glowing, glowing, before.glowing, after.glowing),
        (
            mask.no_gravity,
            no_gravity,
            before.no_gravity,
            after.no_gravity,
        ),
    ] {
        if enabled && old != new {
            if new {
                compound.insert(key.clone(), Tag::Byte(1));
            } else {
                compound.remove(key);
            }
        }
    }
}

impl Game<'_> {
    fn read_raw_base(&self, id: u32) -> EntityBaseState {
        base_from_tag(self.persist.raw.get(&id))
    }

    fn write_raw_base_diff(
        &mut self,
        id: u32,
        before: EntityBaseState,
        after: EntityBaseState,
        mask: RawMask,
    ) {
        if !mask.changed(before, after) {
            return;
        }
        let raw = self
            .persist
            .raw
            .entry(id)
            .or_insert_with(|| Tag::Compound(Default::default()));
        write_base_diff(raw, before, after, mask);
    }

    /// Reads the vanilla `Entity` base state and fire rules for any live target.
    pub(super) fn read_entity_base(&self, target: Target) -> Option<EntityBaseRead> {
        let normal = |state| {
            Some(EntityBaseRead {
                state,
                fire_immune: false,
                never_burns: false,
            })
        };
        match target {
            Target::Player | Target::Guest(_) => {
                let p = self.native_player_body(target)?;
                normal(EntityBaseState {
                    fire_ticks: p.fire_ticks,
                    silent: p.silent,
                    glowing: p.glowing,
                    no_gravity: p.no_gravity,
                    invulnerable: p.health.permanently_invulnerable,
                })
            }
            Target::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                Some(EntityBaseRead {
                    state: EntityBaseState {
                        fire_ticks: m.fire_ticks,
                        silent: m.silent,
                        glowing: m.glowing,
                        no_gravity: m.no_gravity,
                        invulnerable: m.invulnerable_flag,
                    },
                    fire_immune: m.kind.flags.fire_immune,
                    never_burns: false,
                })
            }
            Target::Item(id) => {
                let item = self.dropped.iter().find(|i| i.id == id)?;
                let raw = self.read_raw_base(id);
                let fire_immune =
                    self.stack_can_be_hurt_by(&item.stack, "minecraft:in_fire") == Some(false);
                Some(EntityBaseRead {
                    state: EntityBaseState {
                        fire_ticks: item.fire_ticks,
                        no_gravity: item.no_gravity,
                        ..raw
                    },
                    fire_immune,
                    never_burns: false,
                })
            }
            Target::Orb(id) => {
                let orb = self.orbs.iter().find(|o| o.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    fire_ticks: orb.fire_ticks,
                    no_gravity: orb.no_gravity,
                    ..raw
                })
            }
            Target::Stand(id) => {
                let stand = self.armor_stands.iter().find(|s| s.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    fire_ticks: stand.fire_ticks,
                    no_gravity: stand.no_gravity,
                    ..raw
                })
            }
            Target::Projectile(id) => {
                let proj = self.creatures.projectiles.iter().find(|p| p.id == id)?;
                let raw = self.read_raw_base(id);
                let fire_kind = BuiltinFireKind::from_projectile(&proj.kind);
                Some(EntityBaseRead {
                    state: EntityBaseState {
                        fire_ticks: projectile_fire_ticks(proj),
                        no_gravity: proj.no_gravity,
                        ..raw
                    },
                    fire_immune: fire_kind.fire_immune(),
                    never_burns: fire_kind.never_burns(),
                })
            }
            Target::Boat(id) => {
                let boat = self.boats.iter().find(|b| b.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    fire_ticks: boat.fire_ticks,
                    no_gravity: boat.no_gravity,
                    ..raw
                })
            }
            Target::Cart(id) => {
                let cart = self.carts.iter().find(|c| c.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    no_gravity: cart.no_gravity,
                    ..raw
                })
            }
            Target::Tnt(id) => {
                let tnt = self.tnts.iter().find(|t| t.id == id)?;
                let raw = self.read_raw_base(id);
                Some(EntityBaseRead {
                    state: EntityBaseState {
                        no_gravity: tnt.no_gravity,
                        ..raw
                    },
                    fire_immune: true,
                    never_burns: false,
                })
            }
            Target::Falling(id) => {
                // It keeps its saved compound itself, as `/data` and the chunk save read it.
                let falling = self.falling.iter().find(|f| f.id == id)?;
                normal(EntityBaseState {
                    no_gravity: falling.no_gravity,
                    ..base_from_tag(falling.saved.as_ref().map(|saved| &saved.1))
                })
            }
            Target::Rocket(id) => {
                let rocket = self.rockets.iter().find(|r| r.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    silent: rocket.silent,
                    ..raw
                })
            }
            Target::Trident(id) => {
                let trident = self.tridents.iter().find(|t| t.id == id)?;
                let raw = self.read_raw_base(id);
                normal(EntityBaseState {
                    fire_ticks: trident.fire_ticks,
                    no_gravity: trident.no_gravity,
                    ..raw
                })
            }
            Target::Crystal(id) => {
                let crystal = self.crystals.iter().find(|c| c.id == id)?;
                let raw = self.read_raw_base(id);
                Some(EntityBaseRead {
                    state: EntityBaseState {
                        fire_ticks: crystal.fire_ticks,
                        invulnerable: crystal.invulnerable,
                        ..raw
                    },
                    fire_immune: true,
                    never_burns: false,
                })
            }
            Target::Dragon(id) => {
                let _ = self.dragon.get(id)?;
                Some(EntityBaseRead {
                    state: self.read_raw_base(id),
                    fire_immune: true,
                    never_burns: false,
                })
            }
            Target::DragonPart(id) => {
                self.level_dragon_part(id)?;
                Some(EntityBaseRead {
                    state: EntityBaseState::default(),
                    fire_immune: true,
                    never_burns: false,
                })
            }
            Target::Frame(id) => {
                self.item_frames.iter().find(|f| f.id == id)?;
                normal(self.read_raw_base(id))
            }
            Target::Painting(id) => {
                self.paintings.iter().find(|p| p.id == id)?;
                normal(self.read_raw_base(id))
            }
            Target::Other(id) => {
                let other = self.others.iter().find(|o| o.id == id)?;
                let fire_kind = BuiltinFireKind::from_type_id(&other.kind);
                Some(EntityBaseRead {
                    state: self.read_raw_base(id),
                    fire_immune: fire_kind.fire_immune(),
                    never_burns: fire_kind.never_burns(),
                })
            }
            Target::Fangs(id) => {
                self.fangs.list.iter().find(|f| f.id == id)?;
                normal(self.read_raw_base(id))
            }
            Target::Cushion(id) => {
                self.cushions.iter().find(|c| c.id == id)?;
                normal(self.read_raw_base(id))
            }
            Target::Spawner(id) => {
                // Its saved compound too is its own, not `persist.raw`'s.
                let spawner = self.ominous_spawners.iter().find(|s| s.id == id)?;
                normal(base_from_tag(spawner.raw.as_deref()))
            }
            Target::Cloud(id) => {
                self.breath_clouds.iter().find(|c| c.id == id)?;
                Some(EntityBaseRead {
                    state: self.read_raw_base(id),
                    fire_immune: true,
                    never_burns: false,
                })
            }
            Target::General(id) => {
                let row = self
                    .resident_entities
                    .general
                    .rows
                    .iter()
                    .find(|row| row.id == id)?;
                normal(row.base)
            }
            Target::Hook(id) => {
                let (hook, _) = self.fishing_hook_by_id(id)?;
                normal(hook.base)
            }
            Target::Knot(id) => {
                let knot = self.natural_knot_ref(id)?;
                normal(knot.base)
            }
        }
    }

    /// Updates the vanilla `Entity` base state for any live target that owns a
    /// record. Returns `false` for a missing entity or a dragon part.
    pub(super) fn update_entity_base(
        &mut self,
        target: Target,
        update: impl FnOnce(&mut EntityBaseState),
    ) -> bool {
        match target {
            Target::Player | Target::Guest(_) => {
                let Some(p) = self.native_player_body_mut(target) else {
                    return false;
                };
                let mut state = EntityBaseState {
                    fire_ticks: p.fire_ticks,
                    silent: p.silent,
                    glowing: p.glowing,
                    no_gravity: p.no_gravity,
                    invulnerable: p.health.permanently_invulnerable,
                };
                update(&mut state);
                p.fire_ticks = state.fire_ticks;
                p.silent = state.silent;
                p.glowing = state.glowing;
                p.no_gravity = state.no_gravity;
                p.health.permanently_invulnerable = state.invulnerable;
                true
            }
            Target::Mob(id) => {
                let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
                    return false;
                };
                let mut state = EntityBaseState {
                    fire_ticks: m.fire_ticks,
                    silent: m.silent,
                    glowing: m.glowing,
                    no_gravity: m.no_gravity,
                    invulnerable: m.invulnerable_flag,
                };
                update(&mut state);
                m.fire_ticks = state.fire_ticks;
                m.silent = state.silent;
                m.glowing = state.glowing;
                m.no_gravity = state.no_gravity;
                m.invulnerable_flag = state.invulnerable;
                m.needs_sync = true;
                true
            }
            Target::Item(id) => {
                let Some(index) = self.dropped.iter().position(|i| i.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.dropped[index].fire_ticks,
                    no_gravity: self.dropped[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.dropped[index].fire_ticks = after.fire_ticks;
                self.dropped[index].no_gravity = after.no_gravity;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Orb(id) => {
                let Some(index) = self.orbs.iter().position(|o| o.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.orbs[index].fire_ticks,
                    no_gravity: self.orbs[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.orbs[index].fire_ticks = after.fire_ticks;
                self.orbs[index].no_gravity = after.no_gravity;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Stand(id) => {
                let Some(index) = self.armor_stands.iter().position(|s| s.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.armor_stands[index].fire_ticks,
                    no_gravity: self.armor_stands[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.armor_stands[index].fire_ticks = after.fire_ticks;
                self.armor_stands[index].no_gravity = after.no_gravity;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Projectile(id) => {
                let Some(index) = self.creatures.projectiles.iter().position(|p| p.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: projectile_fire_ticks(&self.creatures.projectiles[index]),
                    no_gravity: self.creatures.projectiles[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.creatures.projectiles.update(index, |p| {
                    p.fire_ticks = after.fire_ticks;
                    if let Some(arrow) = p.arrow.as_mut() {
                        write_arrow_fire(arrow, before.fire_ticks, after.fire_ticks);
                    }
                    p.no_gravity = after.no_gravity;
                });
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Boat(id) => {
                let Some(index) = self.boats.iter().position(|b| b.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.boats[index].fire_ticks,
                    no_gravity: self.boats[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.boats.update(index, |b| {
                    b.fire_ticks = after.fire_ticks;
                    b.no_gravity = after.no_gravity;
                });
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Cart(id) => {
                let Some(index) = self.carts.iter().position(|c| c.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    no_gravity: self.carts[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.carts.update(index, |c| {
                    c.no_gravity = after.no_gravity;
                });
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Tnt(id) => {
                let Some(index) = self.tnts.iter().position(|t| t.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    no_gravity: self.tnts[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.tnts[index].no_gravity = after.no_gravity;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Falling(id) => {
                let uuid = self.uuid_for(id);
                let Some(index) = self.falling.iter().position(|f| f.id == id) else {
                    return false;
                };
                let falling = &self.falling[index];
                let before = EntityBaseState {
                    no_gravity: falling.no_gravity,
                    ..base_from_tag(falling.saved.as_ref().map(|saved| &saved.1))
                };
                let mut after = before;
                update(&mut after);
                if RawMask::ALL.changed(before, after) {
                    self.falling.update(index, |f| {
                        f.no_gravity = after.no_gravity;
                        let saved = f.saved.get_or_insert_with(|| {
                            Box::new((uuid, Tag::Compound(Default::default())))
                        });
                        write_base_diff(&mut saved.1, before, after, RawMask::ALL);
                    });
                }
                true
            }
            Target::Rocket(id) => {
                let Some(index) = self.rockets.iter().position(|r| r.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    silent: self.rockets[index].silent,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.rockets[index].silent = after.silent;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        silent: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Trident(id) => {
                let Some(index) = self.tridents.iter().position(|t| t.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.tridents[index].fire_ticks,
                    no_gravity: self.tridents[index].no_gravity,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.tridents[index].fire_ticks = after.fire_ticks;
                self.tridents[index].no_gravity = after.no_gravity;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        no_gravity: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Crystal(id) => {
                let Some(index) = self.crystals.iter().position(|c| c.id == id) else {
                    return false;
                };
                let raw = self.read_raw_base(id);
                let before = EntityBaseState {
                    fire_ticks: self.crystals[index].fire_ticks,
                    invulnerable: self.crystals[index].invulnerable,
                    ..raw
                };
                let mut after = before;
                update(&mut after);
                self.crystals[index].fire_ticks = after.fire_ticks;
                self.crystals[index].invulnerable = after.invulnerable;
                self.write_raw_base_diff(
                    id,
                    before,
                    after,
                    RawMask {
                        fire: false,
                        invulnerable: false,
                        ..RawMask::ALL
                    },
                );
                true
            }
            Target::Dragon(id) => {
                if self.dragon.get(id).is_none() {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::DragonPart(_) => false,
            Target::Frame(id) => {
                if !self.item_frames.iter().any(|f| f.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::Painting(id) => {
                if !self.paintings.iter().any(|p| p.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::Other(id) => {
                if !self.others.iter().any(|o| o.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::Fangs(id) => {
                if !self.fangs.list.iter().any(|f| f.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::Cushion(id) => {
                if !self.cushions.iter().any(|c| c.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::Spawner(id) => {
                let Some(index) = self.ominous_spawners.iter().position(|s| s.id == id) else {
                    return false;
                };
                let before = base_from_tag(self.ominous_spawners[index].raw.as_deref());
                let mut after = before;
                update(&mut after);
                if RawMask::ALL.changed(before, after) {
                    self.ominous_spawners.update(index, |s| {
                        let raw = s
                            .raw
                            .get_or_insert_with(|| Box::new(Tag::Compound(Default::default())));
                        write_base_diff(raw, before, after, RawMask::ALL);
                    });
                }
                true
            }
            Target::Cloud(id) => {
                if !self.breath_clouds.iter().any(|c| c.id == id) {
                    return false;
                }
                let before = self.read_raw_base(id);
                let mut after = before;
                update(&mut after);
                self.write_raw_base_diff(id, before, after, RawMask::ALL);
                true
            }
            Target::General(id) => {
                let Some(row) = self
                    .resident_entities
                    .general
                    .rows
                    .iter_mut()
                    .find(|row| row.id == id)
                else {
                    return false;
                };
                update(&mut row.base);
                true
            }
            Target::Hook(id) => {
                let Some(hook) = self.fishing_hook_by_id_mut(id) else {
                    return false;
                };
                update(&mut hook.base);
                true
            }
            Target::Knot(id) => {
                let Some(knot) = self.natural_knot_mut(id) else {
                    return false;
                };
                update(&mut knot.base);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_fire_is_read_from_the_arrow_state() {
        use crate::projectiles::Projectile;
        let mut p = Projectile::new(ProjectileKind::Snowball, Default::default(), None);
        p.fire_ticks = 0;
        assert_eq!(projectile_fire_ticks(&p), 0);
        let mut arrow = crate::arrows::ArrowState::new();
        arrow.fire_ticks = 400;
        p.arrow = Some(Box::new(arrow));
        assert_eq!(projectile_fire_ticks(&p), 400);
        let a = p.arrow.as_mut().unwrap();
        a.fire_ticks = 0;
        a.synced_fire = true;
        assert_eq!(projectile_fire_ticks(&p), 1);
        let a = p.arrow.as_mut().unwrap();
        a.synced_fire = false;
        assert_eq!(projectile_fire_ticks(&p), 0);
    }

    #[test]
    fn an_update_that_leaves_the_fire_alone_leaves_the_arrow_alone() {
        let mut arrow = crate::arrows::ArrowState::new();
        arrow.fire_ticks = 0;
        arrow.synced_fire = true;
        // The read value of a flag-only arrow is 1; writing it back unchanged keeps the arrow.
        write_arrow_fire(&mut arrow, 1, 1);
        assert_eq!((arrow.fire_ticks, arrow.synced_fire), (0, true));
        write_arrow_fire(&mut arrow, 1, 80);
        assert_eq!((arrow.fire_ticks, arrow.synced_fire), (80, true));
        write_arrow_fire(&mut arrow, 80, 0);
        assert_eq!((arrow.fire_ticks, arrow.synced_fire), (0, false));
    }

    #[test]
    fn builtin_fire_kind_and_is_on_fire_follow_vanilla_rules() {
        for immune in [
            "minecraft:tnt",
            "minecraft:end_crystal",
            "minecraft:ender_dragon",
            "minecraft:area_effect_cloud",
        ] {
            let kind = BuiltinFireKind::from_type_id(immune);
            assert!(kind.fire_immune(), "{immune}");
            assert!(!kind.never_burns(), "{immune}");
            let read = EntityBaseRead {
                state: EntityBaseState {
                    fire_ticks: 40,
                    ..Default::default()
                },
                fire_immune: kind.fire_immune(),
                never_burns: kind.never_burns(),
            };
            assert!(!read.is_on_fire(), "{immune} never burns");
        }

        for kind in [
            BuiltinFireKind::from_type_id("minecraft:wither_skull"),
            BuiltinFireKind::from_type_id("minecraft:shulker_bullet"),
            BuiltinFireKind::from_projectile(&ProjectileKind::WitherSkull { dangerous: false }),
            BuiltinFireKind::from_projectile(&ProjectileKind::ShulkerBullet {
                target: None,
                dir: Some(1),
                steps: 0,
                delta: [0.0; 3],
                seed: 0,
            }),
        ] {
            assert!(!kind.fire_immune());
            assert!(kind.never_burns());
            let read = EntityBaseRead {
                state: EntityBaseState {
                    fire_ticks: 40,
                    ..Default::default()
                },
                fire_immune: kind.fire_immune(),
                never_burns: kind.never_burns(),
            };
            assert!(!read.is_on_fire());
        }

        for normal in [
            BuiltinFireKind::from_type_id("minecraft:oak_boat"),
            BuiltinFireKind::from_type_id("minecraft:marker"),
            BuiltinFireKind::from_projectile(&ProjectileKind::Snowball),
        ] {
            assert!(!normal.fire_immune());
            assert!(!normal.never_burns());
            let burning = EntityBaseRead {
                state: EntityBaseState {
                    fire_ticks: 10,
                    ..Default::default()
                },
                fire_immune: normal.fire_immune(),
                never_burns: normal.never_burns(),
            };
            assert!(burning.is_on_fire());
            let extinguished = EntityBaseRead {
                state: EntityBaseState {
                    fire_ticks: 0,
                    ..Default::default()
                },
                ..burning
            };
            assert!(!extinguished.is_on_fire());
        }
    }
}
