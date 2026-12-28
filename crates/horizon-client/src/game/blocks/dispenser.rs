//! Dispenser behaviours: `DispenserBlock.getDispenseMethod(..).dispense` with
//! every `DispenseItemBehavior` registration of vanilla that Horizon has the
//! entities for. A behaviour returns what is left in the slot and the level
//! event it plays (`DefaultDispenseItemBehavior.dispense` then plays that
//! event and the smoke animation, event 2000).
use super::{Game, item_abilities::ability, native_hooks::PlacementReview};
use super::{entity_sections::section_order, level_sounds::LevelSound};
use horizon_client::{
    Result,
    collisions::SceneCollisions,
    containers::BlockEntity,
    items::{ItemStack, Items},
    mobs::{Mob, Species, equip::equippable, sulfur_cube},
    particles::{ParticleOptions, ParticleType},
    projectiles::{Projectile, ProjectileKind},
};
use mod_api::SoundSource;
// Its old home, for mixin code that names it here.
use horizon_core::{
    geometry::{Aabb, Direction, Vec3},
    position::BlockPos,
    random::RandomSource,
};
use horizon_world::{
    fluid::FluidKind,
    level::{ItemKind, PlaceContext, PlaceOutcome, PlacementSource},
    registry::BlockStateId,
};
use std::sync::Arc;

pub(super) type Pos = (i32, i32, i32);

/// The sound event of a plain click, a failed dispense and a launched projectile.
pub(super) const CLICK: i32 = 1000;
pub(super) const FAIL: i32 = 1001;

fn step(d: Direction) -> [i32; 3] {
    match d {
        Direction::Down => [0, -1, 0],
        Direction::Up => [0, 1, 0],
        Direction::North => [0, 0, -1],
        Direction::South => [0, 0, 1],
        Direction::West => [-1, 0, 0],
        Direction::East => [1, 0, 0],
    }
}
pub(super) fn offset(p: Pos, d: Direction) -> Pos {
    let s = step(d);
    (p.0 + s[0], p.1 + s[1], p.2 + s[2])
}
/// `Direction.get3DDataValue`.
fn data_value(d: Direction) -> i32 {
    match d {
        Direction::Down => 0,
        Direction::Up => 1,
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
    }
}
/// `Direction.toYRot` (vertical directions give 270 through `data2d = -1`).
fn y_rot(d: Direction) -> f32 {
    match d {
        Direction::South => 0.0,
        Direction::West => 90.0,
        Direction::North => 180.0,
        Direction::East => 270.0,
        _ => 270.0,
    }
}
fn block_box(p: Pos) -> Aabb {
    Aabb::new(
        Vec3::new(f64::from(p.0), f64::from(p.1), f64::from(p.2)),
        Vec3::new(f64::from(p.0 + 1), f64::from(p.1 + 1), f64::from(p.2 + 1)),
    )
}
fn overlaps(a: Aabb, b: Aabb) -> bool {
    let (a0, a1, b0, b1) = (
        a.min_position(),
        a.max_position(),
        b.min_position(),
        b.max_position(),
    );
    a0.x < b1.x && b0.x < a1.x && a0.y < b1.y && b0.y < a1.y && a0.z < b1.z && b0.z < a1.z
}
/// `ItemStack.shrink(1)`; the slot is empty at zero.
fn shrink(mut stack: ItemStack) -> Option<ItemStack> {
    stack.count = stack.count.saturating_sub(1);
    (stack.count > 0).then_some(stack)
}
/// `TrapezoidFloat.sample`: two level-random floats, plateau-wide middle.
fn trapezoid_float(r: &mut impl RandomSource, min: f32, max: f32, plateau: f32) -> f32 {
    let range = max - min;
    let half = (range - plateau) / 2.0;
    min + r.next_float() * (range - half) + r.next_float() * half
}

/// A dispenser's answer: the slot's new content and the level event played.
pub(super) type Dispensed = (Option<ItemStack>, i32);

/// None keeps vanilla's behaviour; an explicit empty remainder consumes the stack.
fn mod_dispensed(answer: Option<mod_api::Dispensed>, items: &Items) -> Option<Dispensed> {
    use super::api_values::TryIntoEngine;
    answer.and_then(|(stack, event)| Some((stack.try_into_engine(items).ok()?, event)))
}

/// Entities `getEntitiesOfClass(.., AABB(pos))` can find.
#[derive(Clone, Copy)]
enum Target {
    Player,
    /// A server player, by connection: the integrated owner and every guest.
    Guest(u32),
    Mob(usize),
    Stand(usize),
}

/// `EquipmentSlot`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Slot {
    MainHand,
    OffHand,
    Feet,
    Legs,
    Chest,
    Head,
    Body,
    Saddle,
}
impl Slot {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::MainHand => "mainhand",
            Self::OffHand => "offhand",
            Self::Feet => "feet",
            Self::Legs => "legs",
            Self::Chest => "chest",
            Self::Head => "head",
            Self::Body => "body",
            Self::Saddle => "saddle",
        }
    }
    pub(super) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "mainhand" => Self::MainHand,
            "offhand" => Self::OffHand,
            "feet" => Self::Feet,
            "legs" => Self::Legs,
            "chest" => Self::Chest,
            "head" => Self::Head,
            "body" => Self::Body,
            "saddle" => Self::Saddle,
            _ => return None,
        })
    }
    /// The player's armour array index (head, chest, legs, feet).
    fn armor_index(self) -> Option<usize> {
        match self {
            Self::Head => Some(0),
            Self::Chest => Some(1),
            Self::Legs => Some(2),
            Self::Feet => Some(3),
            _ => None,
        }
    }
    /// `ArmorStand` equipment index (mainhand, offhand, feet, legs, chest, head).
    fn stand_index(self) -> Option<usize> {
        match self {
            Self::MainHand => Some(0),
            Self::OffHand => Some(1),
            Self::Feet => Some(2),
            Self::Legs => Some(3),
            Self::Chest => Some(4),
            Self::Head => Some(5),
            _ => None,
        }
    }
}

fn equine(s: Species) -> bool {
    matches!(
        s,
        Species::Horse
            | Species::Donkey
            | Species::Mule
            | Species::SkeletonHorse
            | Species::ZombieHorse
            | Species::Camel
            | Species::CamelHusk
            | Species::Llama
            | Species::TraderLlama
    )
}
/// Mobs with species-specific body equipment.
pub(super) fn body_equipment_species(s: Species) -> bool {
    equine(s)
        || matches!(s, Species::Wolf | Species::HappyGhast | Species::SulfurCube)
        || horizon_client::mobs::nautilus::is_nautilus(s)
}
/// What a mob holds in a slot.
pub(super) fn mob_slot_item(m: &Mob, slot: Slot) -> Option<Arc<str>> {
    let x = &m.extra;
    match slot {
        Slot::MainHand | Slot::OffHand | Slot::Feet | Slot::Legs | Slot::Chest | Slot::Head => {
            horizon_client::mobs::finalize::item(m, slot as usize)
        }
        Slot::Body => x.body_stack().map(|s| s.item.clone()),
        Slot::Saddle => m.saddle_item().map(|s| s.item),
    }
}
/// `LivingEntity.canUseSlot` and its overrides.
pub(in crate::game) fn mob_can_use_slot(m: &Mob, slot: Slot) -> bool {
    let s = m.species();
    let grown = m.alive() && !m.is_baby();
    match s {
        Species::Pig | Species::Strider if slot == Slot::Saddle => grown,
        Species::Horse
        | Species::SkeletonHorse
        | Species::ZombieHorse
        | Species::Llama
        | Species::TraderLlama => true,
        _ if equine(s) && slot == Slot::Saddle => grown && m.extra.tame,
        _ if horizon_client::mobs::nautilus::is_nautilus(s)
            && matches!(slot, Slot::Saddle | Slot::Body) =>
        {
            grown && m.extra.tame
        }
        Species::SulfurCube | Species::HappyGhast if slot == Slot::Body => grown,
        _ => true,
    }
}
/// `mob_can_use_slot` for the `EquipmentSlot` ordinal a command addresses.
pub(in crate::game) fn mob_can_use_equipment_slot(m: &Mob, index: usize) -> bool {
    horizon_items::equipment::SLOT_NAMES
        .get(index)
        .and_then(|name| Slot::from_name(name))
        .is_some_and(|slot| mob_can_use_slot(m, slot))
}
/// `Mob.canDispenserEquipIntoSlot` and its overrides.
fn mob_can_dispenser_equip(m: &Mob, slot: Slot) -> bool {
    let s = m.species();
    let loot = m.extra.pick_up_loot;
    match s {
        Species::Pig | Species::Strider => slot == Slot::Saddle || loot,
        _ if equine(s) => matches!(slot, Slot::Body | Slot::Saddle) && m.extra.tame || loot,
        _ if horizon_client::mobs::nautilus::is_nautilus(s) => {
            matches!(slot, Slot::Body | Slot::Saddle) || loot
        }
        Species::SulfurCube | Species::HappyGhast => slot == Slot::Body,
        Species::Dolphin | Species::Panda | Species::Fox => slot == Slot::MainHand && loot,
        Species::Allay => false,
        _ => loot,
    }
}
/// `getEquipSound`: the saddle overrides of pigs, striders, horses, camels and nautili.
pub(super) fn equip_sound(m: &Mob, slot: Slot, default: Option<String>) -> Option<String> {
    if slot != Slot::Saddle {
        return default;
    }
    let s = m.species();
    Some(match s {
        Species::Pig => "minecraft:entity.pig.saddle".into(),
        Species::Strider => "minecraft:entity.strider.saddle".into(),
        Species::Camel => "minecraft:entity.camel.saddle".into(),
        Species::CamelHusk => "minecraft:entity.camel_husk.saddle".into(),
        _ if equine(s) => "minecraft:entity.horse.saddle".into(),
        _ if horizon_client::mobs::nautilus::is_nautilus(s) => {
            if m.fluids.eye_in_water {
                "minecraft:item.nautilus_saddle_underwater_equip".into()
            } else {
                "minecraft:item.nautilus_saddle_equip".into()
            }
        }
        _ => return default,
    })
}
pub(super) fn mob_set_slot(m: &mut Mob, slot: Slot, stack: ItemStack) {
    m.set_equipment_stack(slot as usize, Some(stack));
}

impl Game<'_> {
    fn prop(&self, state: BlockStateId, key: &str) -> Option<String> {
        self.pack
            .assets
            .registry
            .state(state)?
            .properties
            .get(key)
            .cloned()
    }
    /// The same block with other properties (`withProperty`).
    pub(super) fn with_props(
        &self,
        state: BlockStateId,
        props: &[(&str, &str)],
    ) -> Option<BlockStateId> {
        let mut s = self.pack.assets.registry.state(state)?.clone();
        for (k, v) in props {
            s.properties.insert((*k).to_owned(), (*v).to_owned());
        }
        self.pack.assets.registry.resolve(&s).ok()
    }
    fn block_at(&self, p: Pos) -> BlockStateId {
        self.world.block(p.0, p.1, p.2)
    }
    fn dispenser_block_name(&self, p: Pos) -> std::sync::Arc<str> {
        self.res.facts().get(self.block_at(p)).name.clone()
    }
    fn in_block_tag(&self, tag: &str, block: &str) -> bool {
        self.res
            .items()
            .block_tags
            .get(tag)
            .is_some_and(|s| s.contains(block))
    }
    fn water_at(&self, p: Pos) -> bool {
        matches!(
            self.res.behaviours().fluid_kind(self.block_at(p)),
            FluidKind::Water | FluidKind::FlowingWater
        )
    }
    fn center(p: Pos) -> [f64; 3] {
        [
            f64::from(p.0) + 0.5,
            f64::from(p.1) + 0.5,
            f64::from(p.2) + 0.5,
        ]
    }
    pub(super) fn pos_of(p: Pos) -> BlockPos {
        BlockPos::new(p.0, p.1, p.2)
    }

    // ---- level events (LevelEventHandler) ----

    /// The dispenser level events: 1000 click, 1001 fail, 1002 launch, 1004
    /// firework shoot, 1018 blaze shoot and 2000 smoke shot out of the front.
    pub(super) fn dispenser_event(&mut self, id: i32, pos: Pos, data: i32) {
        super::dispense_fixture::record(|| format!("L {id} {},{},{} {data}", pos.0, pos.1, pos.2));
        let c = Self::center(pos);
        match id {
            1000 => self
                .audio
                .play("minecraft:block.dispenser.dispense", Some(c), 1.0, 1.0),
            1001 => self
                .audio
                .play("minecraft:block.dispenser.fail", Some(c), 1.0, 1.2),
            1002 => self
                .audio
                .play("minecraft:block.dispenser.launch", Some(c), 1.0, 1.2),
            1004 => self
                .audio
                .play("minecraft:entity.firework_rocket.shoot", Some(c), 1.0, 1.2),
            // LevelEventHandler runs on the client: its pitch draws come from
            // the client level's random, never the server stream.
            1018 => {
                let r = self.particles.level_random();
                let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
                self.audio
                    .play("minecraft:entity.blaze.shoot", Some(c), 2.0, pitch);
            }
            // SoundSource.BLOCKS, not the wind charge's own NEUTRAL.
            1051 => {
                let pitch = 0.4 / (self.particles.level_random().next_float() * 0.4 + 0.8);
                self.audio.play_on(
                    horizon_client::sound_engine::BLOCKS,
                    "minecraft:entity.wind_charge.throw",
                    Some(c),
                    0.5,
                    pitch,
                );
            }
            1049 => self
                .audio
                .play("minecraft:block.crafter.craft", Some(c), 1.0, 1.0),
            1050 => self
                .audio
                .play("minecraft:block.crafter.fail", Some(c), 1.0, 1.0),
            // LevelEventHandler.shootParticles: smoke for dispensers, white
            // smoke out of a crafter's front.
            2000 | 2010 => {
                let particle = if id == 2010 {
                    ParticleType::WhiteSmoke
                } else {
                    ParticleType::Smoke
                };
                // `Direction.from3DDataValue`: `abs(data % 6)`.
                let s = match (data % 6).abs() {
                    0 => [0, -1, 0],
                    1 => [0, 1, 0],
                    2 => [0, 0, -1],
                    3 => [0, 0, 1],
                    4 => [-1, 0, 0],
                    _ => [1, 0, 0],
                };
                for _ in 0..10 {
                    let r = self.particles.level_random();
                    let pow = r.next_double() * 0.2 + 0.01;
                    let (sx, sy, sz) = (f64::from(s[0]), f64::from(s[1]), f64::from(s[2]));
                    let p = [
                        f64::from(pos.0)
                            + sx * 0.6
                            + 0.5
                            + sx * 0.01
                            + (r.next_double() - 0.5) * sz * 0.5,
                        f64::from(pos.1)
                            + sy * 0.6
                            + 0.5
                            + sy * 0.01
                            + (r.next_double() - 0.5) * sy * 0.5,
                        f64::from(pos.2)
                            + sz * 0.6
                            + 0.5
                            + sz * 0.01
                            + (r.next_double() - 0.5) * sx * 0.5,
                    ];
                    let v = [
                        sx * pow + r.next_gaussian() * 0.01,
                        sy * pow + r.next_gaussian() * 0.01,
                        sz * pow + r.next_gaussian() * 0.01,
                    ];
                    self.particles.add(&ParticleOptions::simple(particle), p, v);
                }
            }
            _ => {}
        }
    }

    // ---- DefaultDispenseItemBehavior ----

    /// `DispenserBlock.getDispensePosition(source, scale, offset)`; vanilla adds
    /// `scale * step + offset` first, then adds that sum to the block centre.
    fn dispense_position(pos: Pos, facing: Direction, scale: f64, offset: [f64; 3]) -> Vec3 {
        let s = step(facing);
        let c = Self::center(pos);
        Vec3::new(
            c[0] + (scale * f64::from(s[0]) + offset[0]),
            c[1] + (scale * f64::from(s[1]) + offset[1]),
            c[2] + (scale * f64::from(s[2]) + offset[2]),
        )
    }
    /// `DefaultDispenseItemBehavior.spawnItem` at `getDispensePosition`.
    pub(super) fn spawn_dispensed(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
        accuracy: i32,
    ) {
        let s = step(facing);
        let p = Self::dispense_position(pos, facing, 0.7, [0.0; 3]);
        let mut at = [p.x, p.y, p.z];
        at[1] -= if s[1] != 0 { 0.125 } else { 0.156_25 };
        let r = &mut self.world.random;
        let pow = r.next_double() * 0.1 + 0.2;
        let spread = 0.017_227_5 * f64::from(accuracy);
        let v = [
            r.triangle(f64::from(s[0]) * pow, spread),
            r.triangle(0.2, spread),
            r.triangle(f64::from(s[2]) * pow, spread),
        ];
        self.spawn_item_thrown(stack, at, v);
    }
    /// `DefaultDispenseItemBehavior.execute`: drop one item.
    pub(super) fn default_execute(
        &mut self,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
    ) -> Option<ItemStack> {
        let one = Self::one_of(&stack);
        stack.count -= 1;
        self.spawn_dispensed(pos, facing, one, 6);
        (stack.count > 0).then_some(stack)
    }
    /// Drop one item as DefaultDispenseItemBehavior does. For a dispenser hook:
    /// return this remainder in its answer with `CLICK`; the caller plays the
    /// answer's event and smoke once. A client, another dimension or an unloaded
    /// chunk keeps the input stack unchanged.
    #[allow(dead_code)]
    pub(super) fn dispense_default(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        facing: Direction,
        stack: ItemStack,
    ) -> Option<ItemStack> {
        if !(self.serving.is_some() || self.options.dedicated.is_some())
            || dimension != self.dim.id()
            || !self.world.chunks.contains_key(&(pos[0] >> 4, pos[2] >> 4))
        {
            return Some(stack);
        }
        if stack.count == 0 {
            return None;
        }
        self.default_execute((pos[0], pos[1], pos[2]), facing, stack)
    }
    /// `dispense_with_remainder`: `consume_with_remainder` for a mod's dispense answer, in the
    /// level in place; `stack` unchanged off it, as `dispense_default` keeps it.
    pub(super) fn dispense_with_remainder(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        facing: Direction,
        stack: ItemStack,
        remainder: ItemStack,
    ) -> Option<ItemStack> {
        if !(self.serving.is_some() || self.options.dedicated.is_some())
            || dimension != self.dim.id()
            || !self.world.chunks.contains_key(&(pos[0] >> 4, pos[2] >> 4))
            || stack.count == 0
        {
            return Some(stack).filter(|stack| stack.count > 0);
        }
        self.consume_with_remainder((pos[0], pos[1], pos[2]), facing, stack, remainder)
    }
    /// `new DefaultDispenseItemBehavior().dispense(..)` including its events.
    pub(super) fn dispense_default_in_level(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Option<ItemStack> {
        let left = self.default_execute(pos, facing, stack);
        self.dispenser_event(CLICK, pos, 0);
        self.dispenser_event(2000, pos, data_value(facing));
        left
    }
    /// `DefaultDispenseItemBehavior.consumeWithRemainder`: the remainder goes
    /// into the dispenser (`insertItem`) or is dropped.
    pub(super) fn consume_with_remainder(
        &mut self,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
        remainder: ItemStack,
    ) -> Option<ItemStack> {
        stack.count -= 1;
        if stack.count == 0 {
            return Some(remainder);
        }
        let mut rest = remainder;
        if let Some(entity) = self.world.block_entities.get_mut(&pos) {
            let max = self
                .res
                .items()
                .get(&rest.item)
                .map_or(64, |i| i.max_stack)
                .max(1);
            for cell in entity.slots_mut() {
                match cell {
                    None => {
                        let n = rest.count.min(max);
                        *cell = Some(ItemStack {
                            count: n,
                            ..rest.clone()
                        });
                        rest.count -= n;
                    }
                    Some(e) if e.same_item_same_components(&rest) => {
                        let n = rest.count.min(max.saturating_sub(e.count));
                        e.count += n;
                        rest.count -= n;
                    }
                    Some(_) => {}
                }
                if rest.count == 0 {
                    break;
                }
            }
        }
        if rest.count > 0 {
            self.spawn_dispensed(pos, facing, rest, 6);
            self.dispenser_event(CLICK, pos, 0);
            self.dispenser_event(2000, pos, data_value(facing));
        }
        Some(stack)
    }
    /// `ItemStack.hurtAndBreak(amount)` without an entity.
    fn hurt_and_break(&mut self, stack: ItemStack, amount: u32) -> Option<ItemStack> {
        self.damage_stack(&stack, amount.min(i32::MAX as u32) as i32, false)
            .0
    }

    // ---- the registry ----

    /// `ItemStack.isItemEnabled(level.enabledFeatures())`: the item's
    /// required features (vanilla's default set when it declares none) are
    /// a subset of the level's enabled features, whose own empty list is
    /// that same default set. Creative slot sends also check the item of
    /// an empty stack (air); the server accepts empty stacks unconditionally.
    pub(super) fn item_enabled(&self, item: &str) -> bool {
        let enabled = mod_api::FeatureFlags::new(self.enabled_feature_ids().clone());
        let required: &[String] = match self.items().items.get(item) {
            Some(info) => &info.required_features,
            None => &[],
        };
        if required.is_empty() {
            return enabled.contains("minecraft:vanilla");
        }
        required.iter().all(|feature| enabled.contains(feature))
    }

    /// `DispenserBlock.getDispenseMethod(..).dispense(source, stack)`: what the
    /// slot holds afterwards.
    pub(super) fn dispense_item(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Option<ItemStack>> {
        self.dispense_item_from(pos, facing, stack, None)
    }

    pub(super) fn dispense_item_from(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
        slot: Option<u16>,
    ) -> Result<Option<ItemStack>> {
        let mut answer = None;
        if self.serving.is_some() || self.options.dedicated.is_some() {
            // A mod's global `dispenser_acts` first, then the block the dispenser faces
            // (`dispense_method`), then the item's part (`dispense_item`); the first answer wins.
            self.native_dispenser_acts(
                self.dim.id(),
                [pos.0, pos.1, pos.2],
                facing,
                &stack,
                &mut answer,
            );
            if answer.is_none() {
                let front = self.block_at(offset(pos, facing));
                self.native_dispense_method(
                    self.dim.id(),
                    [pos.0, pos.1, pos.2],
                    facing,
                    front,
                    &stack,
                    &mut answer,
                );
            }
            if answer.is_none() {
                self.native_dispense_item(
                    self.dim.id(),
                    [pos.0, pos.1, pos.2],
                    facing,
                    &stack,
                    &mut answer,
                );
            }
        }
        if let Some((left, event)) = mod_dispensed(answer, self.items()) {
            if event == FAIL {
                self.native_block_failed_dispense(
                    self.dim.id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                );
            }
            // DefaultDispenseItemBehavior.dispense: playSound, then playAnimation;
            // a NOOP behaviour (event 0) plays neither.
            if event != 0 {
                self.dispenser_event(event, pos, 0);
                self.dispenser_event(2000, pos, data_value(facing));
            }
            return Ok(left);
        }
        // `DispenserBlock.getDispenseMethod`: an item the level does not
        // enable dispenses with `DEFAULT_BEHAVIOR` — a plain drop — never
        // its registered behaviour.
        if !self.item_enabled(&stack.item) {
            let left = self.default_execute(pos, facing, stack);
            self.dispenser_event(CLICK, pos, 0);
            self.dispenser_event(2000, pos, data_value(facing));
            return Ok(left);
        }
        let item = stack.item.to_string();
        // A stack able to `shears_harvest` is dispensed as shears are, whatever its item.
        let shears = self.stack_shears(&stack, ability::SHEARS_HARVEST);
        let (left, event) = match item.as_str() {
            _ if shears => self.dispense_shears(pos, facing, stack)?,

            "minecraft:arrow"
            | "minecraft:tipped_arrow"
            | "minecraft:spectral_arrow"
            | "minecraft:egg"
            | "minecraft:blue_egg"
            | "minecraft:brown_egg"
            | "minecraft:snowball"
            | "minecraft:ice_ball"
            | "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion"
            | "minecraft:firework_rocket"
            | "minecraft:fire_charge"
            | "minecraft:wind_charge" => self.dispense_projectile(pos, facing, stack),
            "minecraft:armor_stand" => self.dispense_armor_stand(pos, facing, stack),
            "minecraft:chest" => self.dispense_chest(pos, facing, stack),
            "minecraft:lava_bucket"
            | "minecraft:water_bucket"
            | "minecraft:powder_snow_bucket"
            | "minecraft:salmon_bucket"
            | "minecraft:cod_bucket"
            | "minecraft:pufferfish_bucket"
            | "minecraft:tropical_fish_bucket"
            | "minecraft:axolotl_bucket"
            | "minecraft:tadpole_bucket"
            | "minecraft:sulfur_cube_bucket" => self.dispense_filled_bucket(pos, facing, stack)?,
            "minecraft:bucket" => self.dispense_empty_bucket(pos, facing, stack)?,
            "minecraft:flint_and_steel" => self.dispense_flint_and_steel(pos, facing, stack)?,
            "minecraft:bone_meal" => self.dispense_bone_meal(pos, facing, stack)?,
            "minecraft:tnt" => self.dispense_tnt(pos, facing, stack),
            "minecraft:wither_skeleton_skull" => self.dispense_wither_skull(pos, facing, stack)?,
            "minecraft:carved_pumpkin" => self.dispense_carved_pumpkin(pos, facing, stack)?,
            "minecraft:glass_bottle" => self.dispense_glass_bottle(pos, facing, stack)?,
            "minecraft:glowstone" => self.dispense_glowstone(pos, facing, stack)?,
            "minecraft:brush" => self.dispense_brush(pos, facing, stack),
            "minecraft:honeycomb" => self.dispense_honeycomb(pos, facing, stack)?,
            "minecraft:potion" => self.dispense_potion(pos, facing, stack)?,
            // The vanilla shulker-box items only: a content mod's shulker box (or a
            // declared standing/wall item whose id ends with the suffix) is thrown
            // like any other item, as `DispenserBlock`'s DEFAULT_BEHAVIOR does.
            _ if horizon_client::containers::is_vanilla_shulker_box_item(&item)
                && !self
                    .res
                    .behaviours()
                    .item_binding(&item)
                    .is_some_and(|binding| {
                        matches!(
                            binding.kind,
                            ItemKind::StandingAndWall | ItemKind::HangingSign
                        )
                    }) =>
            {
                self.dispense_shulker_box(pos, facing, stack, slot)?
            }
            _ if self.dispenses_as_filled_bucket(&item) => {
                self.dispense_filled_bucket(pos, facing, stack)?
            }
            _ if super::boats::any_boat_wood(&item).is_some() => {
                self.dispense_boat(pos, facing, stack)
            }
            _ if super::minecarts::CartKind::from_id(&item).is_some() => {
                self.dispense_minecart(pos, facing, stack)
            }
            _ => self.dispense_default_method(pos, facing, stack)?,
        };
        if event == FAIL {
            self.native_block_failed_dispense(self.dim.id(), [pos.0, pos.1, pos.2], &item);
        }
        // 26.4's chain runner always plays the animation; a behaviour whose
        // playSuccessSound is its own direct sound (projectiles, ignite, fill
        // bottle) returns event 0 here, having already played it.
        if event != 0 {
            self.dispenser_event(event, pos, 0);
        }
        self.dispenser_event(2000, pos, data_value(facing));
        Ok(left)
    }
    /// `DispenserBlock.getDefaultDispenseMethod`: equipment, spawn eggs, or a drop.
    fn dispense_default_method(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        // `ItemStack.has(DataComponents.EQUIPPABLE)`: the stack's own, a removed one included.
        if equippable(self.items(), &stack).is_some() {
            let mut stack = stack;
            if self.dispense_equipment(pos, facing, &mut stack) {
                return Ok((Some(stack).filter(|s| s.count > 0), CLICK));
            }
            return Ok((self.default_execute(pos, facing, stack), CLICK));
        }
        let swallowable = self
            .res
            .items()
            .item_tags
            .get("minecraft:sulfur_cube_swallowable")
            .is_some_and(|t| t.contains(&*stack.item));
        if swallowable {
            let front = offset(pos, facing);
            if self.sulfur_cube_swallow(front, &stack) {
                return Ok((shrink(stack), CLICK));
            }
            return Ok((self.default_execute(pos, facing, stack), CLICK));
        }
        // 26.4: a spawn egg's dispense_behavior list is [spawn_mob]; with
        // ENTITY_DATA removed its type is null and the behavior chain fails
        // with the stack unchanged (no drop). A mod's egg is one by its template.
        if horizon_client::block_entity_item::is_spawn_egg(
            &stack,
            world_items!(self).get(&stack.item),
        ) {
            return self.dispense_spawn_egg(pos, facing, stack);
        }
        Ok((self.default_execute(pos, facing, stack), CLICK))
    }

    // ---- entities ----

    /// Entities whose box overlaps the block at `p`, in `getEntitiesOfClass`
    /// order ([`section_order`]): players are entities of the level like any
    /// other, so they sort with the mobs and stands.
    fn targets_at(&self, p: Pos) -> Vec<Target> {
        let block = block_box(p);
        let key = |at: Vec3, id: u32| (section_order(at), id);
        let mut found: Vec<(_, Target)> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.removed && overlaps(m.bounds(), block))
            .map(|(i, m)| (key(m.position, m.id), Target::Mob(i)))
            .collect();
        found.extend(
            self.armor_stands
                .iter()
                .enumerate()
                .filter(|(_, s)| overlaps(s.bounds(), block))
                .map(|(i, s)| (key(s.position, s.id), Target::Stand(i))),
        );
        // `ServerLevel.getEntities`: every player placed in this level, the
        // integrated owner included (a server has no player of its own), its
        // client loaded or not (it joins the level at placeNewPlayer/respawn).
        if let Some(host) = &self.lan {
            found.extend(
                (host.hub.guests.iter())
                    .filter(|g| host.hub.here(g) && !g.dead && !g.spectator())
                    .filter(|g| overlaps(g.bounds(), block))
                    .map(|g| {
                        (
                            key(
                                Vec3::new(g.position[0], g.position[1], g.position[2]),
                                g.entity_id as u32,
                            ),
                            Target::Guest(g.conn),
                        )
                    }),
            );
        }
        if let Some(v) = self.player_view()
            && v.alive
            && !self.spectator()
            && overlaps(v.bounds, block)
        {
            // The local player joins before the chunks around it load their
            // entities (prepareLevels loads only saved tickets): the lowest id,
            // 0 as `own_entity_id` has it.
            found.push((key(v.position, 0), Target::Player));
        }
        found.sort_by_key(|(k, _)| *k);
        found.into_iter().map(|(_, t)| t).collect()
    }
    /// `EntityType.getYOffset(level, pos, false, box)`: [`Self::drop_offset_from`] without
    /// `movedUp`.
    pub(super) fn drop_offset(&self, width: f64, height: f64, p: Pos) -> f64 {
        self.drop_offset_from(width, height, p, false)
    }
    /// `EntityType.getYOffset(level, pos, movedUp, box)`: the entity box set on
    /// top of the block (`setPos(x + 0.5, y + 1, z + 0.5)`) falls one block
    /// against the collision shapes overlapping that block, or, `moved_up`, two
    /// blocks against those of the block and the one under it.
    pub(super) fn drop_offset_from(&self, width: f64, height: f64, p: Pos, moved_up: bool) -> f64 {
        use horizon_world::{
            block_collision_scan::BlockCollisionScan, collision_context::CollisionContext,
        };
        let h = width / 2.0;
        let (x, z) = (f64::from(p.0) + 0.5, f64::from(p.2) + 0.5);
        let y = f64::from(p.1) + 1.0;
        let entity = Aabb::new(
            Vec3::new(x - h, y, z - h),
            Vec3::new(x + h, y + height, z + h),
        );
        let cell = Aabb::new(
            Vec3::new(
                f64::from(p.0),
                f64::from(p.1) - if moved_up { 1.0 } else { 0.0 },
                f64::from(p.2),
            ),
            Vec3::new(
                f64::from(p.0) + 1.0,
                f64::from(p.1) + 1.0,
                f64::from(p.2) + 1.0,
            ),
        );
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        let mut amount = if moved_up { -2.0 } else { -1.0 };
        // Level.getCollisions(null, aabb): CollisionContext.empty().
        if let Ok(scan) = BlockCollisionScan::new(
            &mut scene,
            CollisionContext::empty(false),
            cell,
            false,
            1_000_000,
        ) {
            for hit in scan.flatten() {
                amount = hit
                    .shape
                    .collide(horizon_core::geometry::Axis::Y, entity, amount);
            }
        }
        1.0 + amount
    }
    /// `EntityType.spawn(.., pos, reason, tryMoveDown, false)` for a mob.
    pub(super) fn spawn_mob_at(&mut self, kind: &str, p: Pos, try_move_down: bool) -> Option<u32> {
        self.spawn_mob_finalized_at(
            kind,
            p,
            try_move_down,
            horizon_client::mobs::spawn_rules::Reason::Dispenser,
        )
    }
    /// `MobBucketItem.spawn`: `EntityType.create(.., EntitySpawnReason.BUCKET, true, false)`.
    /// `Axolotl.finalizeSpawn` returns first for that reason, without a draw.
    pub(super) fn spawn_bucket_mob(&mut self, kind: &str, p: Pos) -> Option<u32> {
        self.spawn_mob_finalized_at(
            kind,
            p,
            true,
            horizon_client::mobs::spawn_rules::Reason::Bucket,
        )
    }
    fn spawn_mob_finalized_at(
        &mut self,
        kind: &str,
        p: Pos,
        try_move_down: bool,
        reason: horizon_client::mobs::spawn_rules::Reason,
    ) -> Option<u32> {
        let name = if kind.contains(':') {
            kind.to_owned()
        } else {
            format!("minecraft:{kind}")
        };
        // Ender Dragons are simulated separately from `Mob` and therefore do
        // not have a mob-type registry entry for the generic dispenser path.
        if name == "minecraft:ender_dragon" {
            // `EntityType.getYOffset` uses the created entity's full 16 by 8
            // bounding box when the dispenser asks to move it down.
            let y_off = if try_move_down {
                self.drop_offset(16.0, 8.0, p)
            } else {
                0.0
            };
            let at = [
                f64::from(p.0) + 0.5,
                f64::from(p.1) + y_off,
                f64::from(p.2) + 0.5,
            ];
            return self.spawn_dragon_spawned(at, super::creatures::SpawnSite::Finalizing(reason));
        }
        let t = self.res.mob_types().get(&name)?.clone();
        let y_off = if try_move_down {
            self.drop_offset(t.width, t.height, p)
        } else {
            0.0
        };
        let at = [
            f64::from(p.0) + 0.5,
            f64::from(p.1) + y_off,
            f64::from(p.2) + 0.5,
        ];
        let site = super::creatures::SpawnSite::Finalizing(reason);
        // EntityType.create: `snapTo(.., Mth.wrapDegrees(level.random.nextFloat() * 360), 0)`.
        let id = if reason == horizon_client::mobs::spawn_rules::Reason::Bucket {
            // The bucket's reason is not among the ones that wrap the yaw
            // itself, so the draw is made here, the same single level draw.
            let yaw = horizon_client::camera::wrap_degrees(self.world.random.next_float() * 360.0);
            self.spawn_mob_facing(&name, at, true, site, yaw)?
        } else {
            self.spawn_mob(&name, at, true, site)?
        };
        Some(id)
    }
    /// `Player.setItemSlot` of a dispensed piece for the player in place:
    /// `onEquipItem` plays the sound and the event; the modifiers follow.
    fn put_on_player(&mut self, slot: Slot, one: &ItemStack) {
        let name = match slot.armor_index() {
            Some(i) => {
                self.armor[i] = Some(one.clone());
                ["head", "chest", "legs", "feet"][i]
            }
            None => {
                self.offhand = Some(one.clone());
                "offhand"
            }
        };
        self.player_equipped(name, Some(one));
        self.apply_equipment();
    }
    /// `EquipmentDispenseItemBehavior.dispenseEquipment`: the first living
    /// entity in front that `canEquipWithDispenser` gets one of the item.
    fn dispense_equipment(&mut self, pos: Pos, facing: Direction, stack: &mut ItemStack) -> bool {
        // The stack's own `equippable`: its slot and allowed entities, and `dispensable`.
        let Some(equippable) = equippable(self.items(), stack) else {
            return false;
        };
        let default = (self.items().get(&stack.item)).is_some_and(|info| info.equip_dispensable);
        let dispensable = horizon_client::item_sync::dispensable(stack, default);
        let Some(slot) = Slot::from_name(equippable.slot).filter(|_| dispensable) else {
            return false;
        };
        // Equippable.equipSound defaults to the generic armour sound.
        let sound = (self.items().get(&stack.item))
            .and_then(|info| info.equip_sound.clone())
            .or_else(|| Some("minecraft:item.armor.equip_generic".into()));
        let front = offset(pos, facing);
        let one = ItemStack {
            count: 1,
            ..stack.clone()
        };
        // `Equippable.canBeEquippedBy`, then the item's parts (`canEquip`) with the stack converted
        // once, for the entity in front.
        let targets = self.targets_at(front);
        let observed = mod_api::__private::item_listens(mod_api::HookId::CanEquip, &stack.item);
        let mut source_slot = observed.then(|| Some(stack.clone()));
        let mut source = source_slot.as_mut().map(|slot| {
            horizon_client::mobs::equip::EquipDecision::new(stack as *const _ as usize as u64, slot)
        });
        let kinds = if observed {
            targets
                .iter()
                .map(|target| match target {
                    Target::Mob(i) => self.mobs[*i].kind.id.as_str(),
                    Target::Stand(_) => "minecraft:armor_stand",
                    _ => "minecraft:player",
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let entities = if observed {
            targets
                .iter()
                .filter_map(|target| match target {
                    Target::Player => Some(self.own_entity_id() as u32),
                    Target::Guest(conn) => self
                        .lan
                        .as_ref()?
                        .hub
                        .guest(*conn)
                        .map(|guest| guest.entity_id as u32),
                    Target::Stand(i) => Some(self.armor_stands[*i].id),
                    Target::Mob(i) => Some(self.mobs[*i].id),
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let input = source.as_deref().map_or(&*stack, |source| source);
        let (tags, prepared) = (
            &self.stations().enchantments.entity_tags,
            self.equip_stack(input, &kinds, &entities),
        );
        let stamp = source.as_ref().and_then(|source| source.stamp());
        let allows = |entity: u32, id: &str| {
            let data = equippable.allows(id, tags);
            self.can_equip(&prepared, equippable.slot, entity, id, data)
        };
        // LivingEntity.canEquipWithDispenser: alive, the slot usable, the
        // item's allowed entities, the slot empty and the dispenser rule.
        let target = targets.into_iter().find(|t| match *t {
            // Player.canUseSlot: every slot; the armour and the off hand are
            // the ones an equippable item can reach.
            Target::Player => {
                allows(self.own_entity_id() as u32, "minecraft:player")
                    && match slot {
                        Slot::OffHand => self.offhand.is_none(),
                        _ => slot.armor_index().is_some_and(|i| self.armor[i].is_none()),
                    }
            }
            Target::Guest(conn) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guest(conn))
                .is_some_and(|g| {
                    allows(g.entity_id as u32, "minecraft:player")
                        && match slot {
                            Slot::OffHand => g.offhand.is_none(),
                            _ => slot.armor_index().is_some_and(|i| g.armor[i].is_none()),
                        }
                }),
            // ArmorStand.canUseSlot: not a locked slot, and a hand needs arms.
            Target::Stand(i) => slot.stand_index().is_some_and(|s| {
                let stand = &self.armor_stands[i];
                allows(stand.id, "minecraft:armor_stand")
                    && !stand.is_disabled(s)
                    && stand.equipment[s].is_none()
            }),
            Target::Mob(i) => {
                let m = &self.mobs[i];
                m.alive()
                    && mob_can_use_slot(m, slot)
                    && allows(m.id, &m.kind.id)
                    && mob_slot_item(m, slot).is_none()
                    && mob_can_dispenser_equip(m, slot)
            }
        });
        let Some(target) = target else {
            return false;
        };
        let entity = match target {
            Target::Player => Some(self.own_entity_id() as u32),
            Target::Guest(conn) => self
                .lan
                .as_ref()
                .and_then(|lan| lan.hub.guest(conn))
                .map(|guest| guest.entity_id as u32),
            Target::Stand(i) => Some(self.armor_stands[i].id),
            Target::Mob(i) => Some(self.mobs[i].id),
        };
        if !entity.is_some_and(|id| self.equip_can_apply(&prepared, id)) {
            return false;
        }
        if let Some(source) = source.as_mut() {
            if !stamp.is_some_and(|stamp| source.matches(stamp)) {
                return false;
            }
            *source.count_mut().expect("live dispenser source") -= 1;
            stack.count = source.count;
        } else {
            stack.count -= 1;
        }
        // setItemSlot: onEquipItem plays the equip sound and the equip event.
        let hook_stack = one.clone();
        let (at, sound, source) = match target {
            Target::Guest(conn) => {
                // The guest's own turn: their state in place, so the slot, the
                // sound, the game event and the equipment sync run as for the host.
                let done = self
                    .for_player(super::commands::Target::Guest(conn), |g| {
                        g.put_on_player(slot, &one)
                    })
                    .is_some();
                if !done {
                    stack.count += 1;
                    return false;
                }
                self.native_block_dispense_armor(
                    self.dim.id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                    "player",
                );
                return true;
            }
            Target::Player => {
                self.put_on_player(slot, &one);
                self.native_block_dispense_armor(
                    self.dim.id(),
                    [pos.0, pos.1, pos.2],
                    &stack.item,
                    "player",
                );
                return true;
            }
            Target::Stand(i) => {
                let sound = self.mod_equip_sound(&hook_stack, slot.name(), sound);
                let stand = &mut self.armor_stands[i];
                if let Some(s) = slot.stand_index() {
                    stand.equipment[s] = Some(one);
                }
                // An armor stand's `getSoundSource()`: Entity's NEUTRAL.
                (Some(stand.position), sound, SoundSource::Neutral)
            }
            Target::Mob(i) => {
                let m = &mut self.mobs[i];
                mob_set_slot(m, slot, one);
                // `Mob.setGuaranteedDrop` (the slot's chance becomes 2.0: it always drops, intact,
                // whatever kills the mob), then `setPersistenceRequired`.
                horizon_client::mobs::finalize::set_drop_chance(m, slot as usize, 2.0);
                m.persistent = true;
                let silent = m.silent;
                let at = m.position;
                let source = m.sound_source();
                let sound = if silent {
                    None
                } else {
                    equip_sound(m, slot, sound)
                };
                let sound = self.mod_equip_sound(&hook_stack, slot.name(), sound);
                (Some(at), sound, source)
            }
        };
        if let Some(at) = at {
            // `onEquipItem` plays the equip sound on the wearer's own source:
            // HOSTILE for a zombie or skeleton, NEUTRAL for a stand.
            if let Some(sound) = sound {
                self.audio
                    .play_on(source.index(), &sound, Some([at.x, at.y, at.z]), 1.0, 1.0);
            }
            let who = match target {
                Target::Mob(i) => Some(horizon_client::mobs::Who::Mob(self.mobs[i].id)),
                Target::Player | Target::Guest(_) | Target::Stand(_) => None,
            };
            let ctx = self.who_context(who, None);
            self.post_game_event("minecraft:equip", [at.x, at.y, at.z], ctx);
        }
        self.native_block_dispense_armor(
            self.dim.id(),
            [pos.0, pos.1, pos.2],
            &stack.item,
            match target {
                Target::Stand(_) => "armor_stand",
                Target::Mob(_) => "mob",
                Target::Player | Target::Guest(_) => "player",
            },
        );
        true
    }
    /// After `EntityType.spawn` / `MobBucketItem.spawn`: `mob.playAmbientSound()`.
    pub(super) fn mob_ambient(&mut self, id: u32) -> Result<()> {
        if self.dragon_spawn_ambient(id) {
            return Ok(());
        }
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return Ok(());
        };
        let _save_lease = horizon_client::join_seq::visibility::PassLease::enter();
        let mut m = self.mobs.extract(self.mobs[i].join).unwrap();
        let mut events = Vec::new();
        {
            let w = self.mob_world_base(&[]);
            horizon_client::mobs::ai::ambient_sound(&mut m, &w, &mut events);
        }
        self.mobs.put_back(i, m);
        self.handle_mob_events(events)
    }
    /// A mob a bucket emptied (`MobBucketItem.spawn`): the bucket's components
    /// and entity data (`loadFromBucketTag`), then `setFromBucket(true)`, which
    /// `requiresCustomPersistence` reads, then it calls out. Only the bucket's
    /// data can make it persistent, not the spawn: `spawn_mob_at` creates a
    /// persistent mob. A tadpole's setter does nothing: its `fromBucket` is
    /// always true.
    pub(super) fn mob_placed(&mut self, id: u32, stack: &ItemStack) -> Result<()> {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.persistent = false;
        }
        self.apply_bucket_stack_config(id, stack);
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            match m.species() {
                Species::Cod
                | Species::Salmon
                | Species::Pufferfish
                | Species::TropicalFish
                | Species::Axolotl => m.extra.from_bucket = true,
                Species::SulfurCube => {
                    // SulfurCube.loadFromBucketTag: its own lowercase keys, 0
                    // and false when absent, whatever `Age` the data holds.
                    let data = stack
                        .data()
                        .and_then(|c| c.other("minecraft:bucket_entity_data"));
                    let age = data.and_then(|d| horizon_client::save::number(d.get("age")));
                    m.extra.age = age.unwrap_or(0) as i32;
                    m.extra.age_locked =
                        data.is_some_and(|d| horizon_client::entity_nbt::flag(d, "age_locked"));
                    m.extra.scratch[3] = 1;
                }
                _ => {}
            }
        }
        self.mob_ambient(id)
    }
    /// `SpawnEggItemBehavior.execute`: spawn the type selected by the stack's entity data.
    fn dispense_spawn_egg(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        // `TypedEntityData.getType` null (`[!entity_data]`): SpawnMobDispenseBehavior
        // fails, the chain ends and the stack stays with the failure event. Disallowed in
        // Peaceful, the stack stays too.
        let Some(kind) = self.spawn_egg_type(&stack) else {
            return Ok((Some(stack), FAIL));
        };
        if self.ui.difficulty == 0 && !self.entity_allowed_in_peaceful(&kind) {
            return Ok((Some(stack), CLICK));
        }
        let front = offset(pos, facing);
        let Some(id) = self.spawn_mob_at(&kind, front, facing != Direction::Up) else {
            return Ok((Some(stack), FAIL));
        };
        // EntityType.create: `finalizeSpawn` first, the egg's components after.
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            // SpawnEggItemBehavior's `EntityType.spawn` never calls
            // `setPersistenceRequired`, as a spawn egg used by hand doesn't;
            // only the elder guardian's and copper golem's constructors do.
            m.persistent = matches!(m.species(), Species::ElderGuardian | Species::CopperGolem);
            horizon_client::entity_nbt::apply_item_components(m, &stack);
        }
        // EntityType.updateCustomEntityTag: a configured egg
        // (`/give @s pig_spawn_egg[minecraft:entity_data={…}]`) spawns the mob
        // it describes from a dispenser too, not only from a player's hand.
        self.apply_spawn_egg_entity_data(id, &stack, true);
        self.mob_ambient(id)?;
        // SpawnEggItemBehavior: the entity was placed by the dispenser.
        self.post_block_game_event("minecraft:entity_place", [pos.0, pos.1, pos.2], None, None);
        Ok((shrink(stack), CLICK))
    }

    // ---- ProjectileDispenseBehavior ----

    fn dispense_projectile(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let item = stack.item.to_string();
        let s = step(facing);
        let dir = [f64::from(s[0]), f64::from(s[1]), f64::from(s[2])];
        // The 26.4 `shoot_projectile` registry entries: position scale/offset,
        // uncertainty and power per item (ProjectileItem.DispenseConfig).
        const STANDARD_SCALE: f64 = 0.699_999_988_079_071;
        let (at, uncertainty, power) = match item.as_str() {
            "minecraft:firework_rocket" => (
                Self::dispense_position(pos, facing, 0.500_009_999_999_747_4, [0.0; 3]),
                1.0,
                0.5,
            ),
            "minecraft:fire_charge" | "minecraft:wind_charge" => (
                Self::dispense_position(pos, facing, 1.0, [0.0; 3]),
                6.666_666_5,
                1.0,
            ),
            "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion" => (
                Self::dispense_position(pos, facing, STANDARD_SCALE, [0.0, 0.1, 0.0]),
                3.0,
                1.375,
            ),
            _ => (
                Self::dispense_position(pos, facing, STANDARD_SCALE, [0.0, 0.1, 0.0]),
                6.0,
                1.1,
            ),
        };
        self.shoot_projectile_item(at, dir, &stack, power, uncertainty);
        // `ShootProjectileDispenseBehavior.playSuccessSound`: the configured
        // sound played directly (no level event) half a block out of the
        // front, volume then pitch sampled from the level random.
        let (sound, volume, pitch) = match item.as_str() {
            "minecraft:firework_rocket" => ("minecraft:entity.firework_rocket.shoot", 1.0, 1.2),
            "minecraft:fire_charge" => {
                let r = &mut self.world.random;
                (
                    "minecraft:entity.blaze.shoot",
                    2.0,
                    trapezoid_float(r, 0.8, 1.2, 0.0),
                )
            }
            "minecraft:wind_charge" => {
                let r = &mut self.world.random;
                let pitch = 0.333_333_34 + r.next_float() * (0.5 - 0.333_333_34);
                ("minecraft:entity.wind_charge.throw", 0.5, pitch)
            }
            _ => ("minecraft:block.dispenser.launch", 1.0, 1.2),
        };
        let c = Self::center(pos);
        self.audio.play(
            sound,
            Some([
                c[0] + 0.5 * dir[0],
                c[1] + 0.5 * dir[1],
                c[2] + 0.5 * dir[2],
            ]),
            volume,
            pitch,
        );
        (shrink(stack), 0)
    }

    /// `ProjectileItem.asProjectile` and `Projectile.spawnProjectileUsingShoot`:
    /// one of `stack` fired from `at` along `dir`.
    pub(super) fn shoot_projectile_item(
        &mut self,
        at: Vec3,
        dir: [f64; 3],
        stack: &ItemStack,
        power: f32,
        uncertainty: f32,
    ) {
        let item = stack.item.to_string();
        let one = ItemStack {
            count: 1,
            ..stack.clone()
        };
        // A rocket makes its own random in `launch_angled_rocket`: the constructor's draws
        // and then the shot's spread come from that one.
        if item == "minecraft:firework_rocket" {
            self.launch_angled_rocket(at, &one, None, |own| {
                let mut shot = Projectile::new(ProjectileKind::Snowball, at, None);
                shot.shoot(own, dir, power, uncertainty);
                shot.velocity
            });
            return;
        }
        // `TridentItem.asProjectile`: a thrown trident, not a snowball.
        if item == "minecraft:trident" {
            self.shoot_trident_item(at, dir, stack, power, uncertainty, None);
            return;
        }
        // Projectile.shoot spreads the shot with the projectile's own random.
        match item.as_str() {
            "minecraft:experience_bottle"
            | "minecraft:splash_potion"
            | "minecraft:lingering_potion" => {
                let mut shot = super::potions::thrown_projectile(one, at, false);
                shot.shoot_own(dir, power, uncertainty);
                self.add_projectile(shot);
            }
            _ => {
                let kind = match item.as_str() {
                    "minecraft:arrow" => ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: None,
                    },
                    "minecraft:spectral_arrow" => ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: Some(("minecraft:glowing", 200)),
                    },
                    "minecraft:tipped_arrow" => ProjectileKind::Arrow {
                        base_damage: 2.0,
                        critical: false,
                        effect: tipped_effect(stack),
                    },
                    "minecraft:fire_charge" | "minecraft:wind_charge" => {
                        // asProjectile aims with the level's random first; the
                        // shot along the facing then replaces that motion.
                        let r = &mut self.world.random;
                        let _ = (
                            r.triangle(dir[0], 0.114_85),
                            r.triangle(dir[1], 0.114_85),
                            r.triangle(dir[2], 0.114_85),
                        );
                        if item == "minecraft:wind_charge" {
                            ProjectileKind::WindCharge
                        } else {
                            ProjectileKind::SmallFireball
                        }
                    }
                    "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => {
                        ProjectileKind::Egg
                    }
                    "minecraft:ice_ball" => ProjectileKind::IceBall,
                    _ => ProjectileKind::Snowball,
                };
                let mut shot = Projectile::new(kind, at, None);
                shot.set_thrown_stack(&one);
                // ArrowItem/SpectralArrowItem.asProjectile: dispensed arrows
                // may be picked up.
                shot.set_arrow_item(&one);
                if let Some(a) = shot.arrow.as_mut() {
                    a.pickup = horizon_client::arrows::Pickup::Allowed;
                }
                shot.shoot_own(dir, power, uncertainty);
                self.spawn_projectile(shot, &one);
            }
        }
    }

    // ---- entities placed by items ----

    fn dispense_armor_stand(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let front = offset(pos, facing);
        let foot = Vec3::new(
            f64::from(front.0) + 0.5,
            f64::from(front.1),
            f64::from(front.2) + 0.5,
        );
        // EntityType.create rolls a yaw from the level random before the stack config turns it.
        let _ = self.world.random.next_float();
        self.next_entity += 1;
        let (_, uuid) = horizon_client::mobs::living_random();
        self.persist.uuids.insert(self.next_entity, uuid);
        let mut stand =
            horizon_client::entities::ArmorStand::new(self.next_entity, foot, y_rot(facing));
        // EntityType.create / DispenserBlock sets yaw without writing yBodyRot;
        // body_yaw stays 0.0 until the stand's first tickHeadTurn.
        stand.body_yaw = 0.0;
        stand.previous_body_yaw = 0.0;
        self.world.mark_dirty((front.0 >> 4, front.2 >> 4));
        self.armor_stands.push(stand);
        // EntityType.appendDefaultStackConfig: the dispenser's yaw first, then
        // the item's createDefaultStackConfig with no user.
        self.apply_item_stack_config(
            super::commands::Target::Stand(self.next_entity),
            "minecraft:armor_stand",
            &stack,
            false,
        );
        // `ArmorStandItem.playSound` after the spawn.
        self.audio.play(
            "minecraft:entity.armor_stand.place",
            Some([foot.x, foot.y, foot.z]),
            0.75,
            0.8,
        );
        (shrink(stack), CLICK)
    }
    /// `EquipChestBehavior`: a tame, alive, chestless chested horse in front
    /// gets the chest, with its equip sound pitched by two level-random floats.
    fn dispense_chest(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let front = offset(pos, facing);
        for target in self.targets_at(front) {
            let Target::Mob(i) = target else { continue };
            let species = self.mobs[i].species();
            if matches!(
                species,
                Species::Donkey | Species::Mule | Species::Llama | Species::TraderLlama
            ) && self.mobs[i].alive()
                && self.mobs[i].extra.tame
                && !self.mobs[i].extra.chested
            {
                self.mobs[i].extra.chested = true;
                let sound = match species {
                    Species::Donkey => "minecraft:entity.donkey.chest",
                    Species::Mule => "minecraft:entity.mule.chest",
                    _ => "minecraft:entity.llama.chest",
                };
                let r = &mut self.world.random;
                let pitch = (r.next_float() - r.next_float()) * 0.2 + 1.0;
                self.audio.play(
                    sound,
                    Some([f64::from(front.0), f64::from(front.1), f64::from(front.2)]),
                    1.0,
                    pitch,
                );
                return (shrink(stack), CLICK);
            }
        }
        // The chain's next behaviour is drop_item.
        (self.default_execute(pos, facing, stack), CLICK)
    }
    /// `PlaceBoatDispenseBehavior`, then the list's `drop_item` when it fails.
    fn dispense_boat(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let Some((wood, chest)) = self.boat_item_wood(&stack) else {
            return (self.default_execute(pos, facing, stack), CLICK);
        };
        let front = offset(pos, facing);
        let s = step(facing);
        let c = Self::center(pos);
        // `EntityType.getWidth`: 1.375 for every boat and raft.
        let outside = 0.5625 + 1.375 / 2.0;
        let (x, y, z) = (
            c[0] + f64::from(s[0]) * outside,
            c[1] + f64::from(s[1]) * f64::from(1.125f32),
            c[2] + f64::from(s[2]) * outside,
        );
        let below = (front.0, front.1 - 1, front.2);
        let y_offset = if self.water_at(front) {
            1.0
        } else if self.res.facts().is_air(self.block_at(front)) && self.water_at(below) {
            0.0
        } else {
            return (self.default_execute(pos, facing, stack), CLICK);
        };
        self.next_entity += 1;
        let mut boat = super::boats::Boat::new(
            self.next_entity,
            wood,
            Vec3::new(x, y + y_offset, z),
            y_rot(facing),
        );
        if chest {
            boat = boat.with_chest();
        }
        self.world.mark_dirty((front.0 >> 4, front.2 >> 4));
        let (id, kind, yaw) = (boat.id, boat.entity_type(), boat.yaw);
        self.boats.push(boat);
        // BoatDispenseItemBehavior: createDefaultStackConfig with no user,
        // then setYRot(direction.toYRot()).
        self.apply_item_stack_config(super::commands::Target::Boat(id), &kind, &stack, false);
        self.set_boat_yaw(id, yaw);
        if self.serving.is_some() || self.options.dedicated.is_some() {
            let boat = self.boats.last().unwrap();
            self.native_vehicle_create(
                boat.entity_type().as_str(),
                [boat.position.x, boat.position.y, boat.position.z],
            );
        }
        (shrink(stack), CLICK)
    }
    /// `PlaceMinecartDispenseBehavior`, then the list's `drop_item` when it fails.
    fn dispense_minecart(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let Some(kind) = self.cart_item_kind(&stack) else {
            return (self.default_execute(pos, facing, stack), CLICK);
        };
        let s = step(facing);
        let c = Self::center(pos);
        let (x, base_y, z) = (
            c[0] + f64::from(s[0]) * 1.125,
            c[1].floor() + f64::from(s[1]),
            c[2] + f64::from(s[2]) * 1.125,
        );
        let front = offset(pos, facing);
        let y_offset = if let Some(rail) = self.rail(None, front.0, front.1, front.2) {
            if rail.shape.is_slope() { 0.6 } else { 0.1 }
        } else {
            if !self.res.facts().is_air(self.block_at(front)) {
                return (self.default_execute(pos, facing, stack), CLICK);
            }
            let below = (front.0, front.1 - 1, front.2);
            let Some(rail) = self.rail(None, below.0, below.1, below.2) else {
                return (self.default_execute(pos, facing, stack), CLICK);
            };
            if facing != Direction::Down && rail.shape.is_slope() {
                -0.4
            } else {
                -0.9
            }
        };
        self.next_entity += 1;
        let cart = super::minecarts::Minecart::new(
            self.next_entity,
            kind,
            Vec3::new(x, base_y + y_offset, z),
        );
        self.world.mark_dirty((front.0 >> 4, front.2 >> 4));
        self.carts.push(cart);
        // AbstractMinecart.createMinecart: createDefaultStackConfig with no user.
        let id = self.next_entity;
        self.apply_item_stack_config(super::commands::Target::Cart(id), kind.id(), &stack, false);
        if self.serving.is_some() || self.options.dedicated.is_some() {
            let cart = self.carts.last().unwrap();
            self.native_vehicle_create(
                cart.kind.id(),
                [cart.position.x, cart.position.y, cart.position.z],
            );
        }
        (shrink(stack), CLICK)
    }

    // ---- buckets ----

    /// The empty bucket: `BucketPickup.pickupBlock`.
    fn dispense_empty_bucket(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = Self::pos_of(offset(pos, facing));
        let picked =
            self.with_level(|b, level, ticks| b.bucket_pickup(level, ticks, target, false));
        self.process_level_events()?;
        match picked {
            Some(filled) => {
                // `BucketPickup.getPickupSound`, played at the front block.
                let sound = match filled {
                    "minecraft:water_bucket" => "minecraft:item.bucket.fill",
                    "minecraft:lava_bucket" => "minecraft:item.bucket.fill_lava",
                    "minecraft:powder_snow_bucket" => "minecraft:item.bucket.fill_powder_snow",
                    other => horizon_world::level::fluid_pickup_sound(
                        horizon_world::fluid::mod_fluid_of_bucket(other)
                            .map_or(FluidKind::Water, FluidKind::Mod),
                    )
                    .unwrap_or("minecraft:item.bucket.fill"),
                };
                self.audio.play(
                    sound,
                    Some([
                        f64::from(target.x),
                        f64::from(target.y),
                        f64::from(target.z),
                    ]),
                    1.0,
                    1.0,
                );
                self.post_block_game_event(
                    "minecraft:fluid_pickup",
                    [target.x, target.y, target.z],
                    None,
                    None,
                );
                let filled = ItemStack::new(filled, 1);
                Ok((
                    self.consume_with_remainder(pos, facing, stack, filled),
                    CLICK,
                ))
            }
            None => Ok((self.default_execute(pos, facing, stack), CLICK)),
        }
    }

    // ---- fire, bone meal and TNT ----

    /// `IgniteDispenseBehavior.playSuccessSound`, via
    /// `FlintAndSteelItem.playSound`: pitch from one level-random float.
    fn flint_sound(&mut self, target: Pos) {
        let pitch = self.world.random.next_float() * 0.4 + 0.8;
        self.audio.play(
            "minecraft:item.flintandsteel.use",
            Some([
                f64::from(target.0),
                f64::from(target.1),
                f64::from(target.2),
            ]),
            1.0,
            pitch,
        );
    }
    fn dispense_flint_and_steel(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let target_pos = Self::pos_of(target);
        let name = self.dispenser_block_name(target);
        let mut success = false;
        // tryIgniteExplosiveEntities: `canExplode` reads the cached
        // `explosionData` (the adopted body's), and its result is
        // `primeTime(false)`'s: with `tnt_explodes` off that is false and
        // the ignite falls through to fire, canLight and priming TNT.
        let cube = self.targets_at(target).into_iter().find_map(|t| match t {
            Target::Mob(i) => {
                let m = &self.mobs[i];
                (m.species() == Species::SulfurCube && m.alive() && !sulfur_cube::primed(m))
                    .then_some(i)
                    .and_then(|i| {
                        // The cached `explosionData` when equipment changes were
                        // collected; a body not yet collected has the live one's.
                        sulfur_cube::adopted_explosion(m)
                            .or_else(|| sulfur_cube::archetype(m).and_then(|a| a.explosion))
                            .map(|e| (i, e.0))
                    })
            }
            _ => None,
        });
        if let Some((i, fuse)) = cube
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
            && sulfur_cube::prime_with_fuse(&mut self.mobs[i], false, fuse)
        {
            // `primeTime` queued its primed sound and `PRIME_FUSE` in
            // the cube's outbox; run them now, as the dispense lights
            // the fuse. No second emission of either here.
            let events = std::mem::take(&mut self.mobs[i].outbox);
            self.handle_mob_events(events)?;
            let left = self.hurt_and_break(stack, 1);
            self.flint_sound(target);
            return Ok((left, 0));
        }
        if self
            .with_level(|b, level, ticks| b.fire_can_be_placed_at(level, ticks, target_pos, facing))
        {
            if !self.native_block_ignite_allowed(target_pos, "flint_and_steel") {
                return Ok((Some(stack), CLICK));
            }
            let fire =
                self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, target_pos));
            self.level_set([target.0, target.1, target.2], fire)?;
            self.post_block_game_event(
                "minecraft:block_place",
                [target.0, target.1, target.2],
                None,
                None,
            );
            success = true;
        } else if let Some(lit) = self.fire_starter_lit(
            [target.0, target.1, target.2],
            step(facing.opposite()),
            [
                f64::from(target.0) + 0.5,
                f64::from(target.1) + 0.5,
                f64::from(target.2) + 0.5,
            ],
            None,
            horizon_client::first_person::Hand::Main,
            &stack,
        ) {
            self.level_set([target.0, target.1, target.2], lit)?;
            self.post_block_game_event(
                "minecraft:block_change",
                [target.0, target.1, target.2],
                None,
                None,
            );
            success = true;
        } else if &*name == "minecraft:tnt"
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES)
            && self.tnt_prime_allowed(target_pos)
        {
            self.spawn_primed_tnt(target_pos, false, None, None);
            self.with_level(|b, level, ticks| b.remove_block(level, ticks, target_pos, false));
            self.process_level_events()?;
            success = true;
        }
        if success {
            let left = self.hurt_and_break(stack, 1);
            self.flint_sound(target);
            return Ok((left, 0));
        }
        Ok((Some(stack), FAIL))
    }
    /// `CampfireBlock.canLight || CandleBlock.canLight || CandleCakeBlock.canLight`.
    pub(super) fn can_light(&self, state: BlockStateId, name: &str) -> bool {
        let lit = self.prop(state, "lit");
        let waterlogged = self.prop(state, "waterlogged");
        let dry_unlit = lit.as_deref() == Some("false") && waterlogged.as_deref() == Some("false");
        ((self.in_block_tag("minecraft:campfires", name)
            || self.in_block_tag("minecraft:candles", name))
            && dry_unlit)
            || (self.in_block_tag("minecraft:candle_cakes", name)
                && lit.as_deref() == Some("false"))
    }
    fn dispense_bone_meal(
        &mut self,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let target_pos = Self::pos_of(target);
        let ask = self.bonemeal(target_pos, false, &mut stack);
        let grown = self.with_level(|b, level, ticks| {
            ask.crop
                .unwrap_or_else(|| b.grow_crop(level, ticks, target_pos, ask.check))
                || b.grow_water_plant(level, ticks, target_pos, None)
        });
        if grown {
            self.level_events
                .push(horizon_world::level::LevelEvent::LevelEvent {
                    id: 1505,
                    pos: target_pos,
                    data: 15,
                    source: None,
                });
        }
        self.process_level_events()?;
        // A canceled `BonemealEvent` that succeeded uses none of the meal.
        let left = if grown && ask.crop != Some(true) {
            shrink(stack)
        } else {
            (stack.count > 0).then_some(stack)
        };
        Ok((left, if grown { CLICK } else { FAIL }))
    }
    fn dispense_tnt(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        // The chain is equip-sulfur-cube before spawn-TNT: `tnt_explodes`
        // gates only the priming (`tnt_prime_allowed` below), so a cube in
        // front still swallows the block with the rule off.
        let front = offset(pos, facing);
        if self.sulfur_cube_swallow(front, &stack) {
            return (shrink(stack), CLICK);
        }
        let target = Self::pos_of(front);
        if !self.tnt_prime_allowed(target) {
            return (Some(stack), FAIL);
        }
        // new PrimedTnt(level, x + 0.5, y, z + 0.5, null), its sound and ENTITY_PLACE.
        let rot = self.world.random.next_double() * f64::from(std::f32::consts::TAU);
        self.add_primed_tnt(target, rot, 80, None, None);
        self.audio.play(
            "minecraft:entity.tnt.primed",
            Some([
                f64::from(target.x) + 0.5,
                f64::from(target.y),
                f64::from(target.z) + 0.5,
            ]),
            1.0,
            1.0,
        );
        self.post_block_game_event(
            "minecraft:entity_place",
            [front.0, front.1, front.2],
            None,
            None,
        );
        (shrink(stack), CLICK)
    }

    // ---- blocks placed by dispensers ----

    fn dispense_wither_skull(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let free = self.res.facts().is_air(self.block_at(target))
            && target.1 >= self.world.bottom_y() + 2
            && self.ui.difficulty != 0
            && self.can_build_wither(target);
        if free {
            let rotation = match facing {
                Direction::Up | Direction::Down => 0,
                other => {
                    // RotationSegment.convertToSegment: the 2D data value * 4.
                    (match other {
                        Direction::South => 0,
                        Direction::West => 1,
                        Direction::North => 2,
                        _ => 3,
                    }) * 4
                }
            };
            let skull = self
                .pack
                .assets
                .registry
                .default_state("minecraft:wither_skeleton_skull")
                .and_then(|s| self.with_props(s, &[("rotation", &rotation.to_string())]));
            if let Some(skull) = skull {
                self.level_set([target.0, target.1, target.2], skull)?;
                if let Some(entity) = BlockEntity::for_block("minecraft:wither_skeleton_skull") {
                    self.world.block_entities.insert(target, entity);
                }
                self.post_block_game_event(
                    "minecraft:block_place",
                    [target.0, target.1, target.2],
                    None,
                    None,
                );
                self.check_wither_spawn([target.0, target.1, target.2])?;
                return Ok((shrink(stack), CLICK));
            }
        }
        let mut stack = stack;
        let equipped = self.dispense_equipment(pos, facing, &mut stack);
        Ok((
            Some(stack).filter(|s| s.count > 0),
            if equipped { CLICK } else { FAIL },
        ))
    }
    /// `WitherSkullBlock.getOrCreateWitherBase().find(level, pos)`: a soul
    /// sand T for the skull row, in any orientation.
    fn can_build_wither(&self, head: Pos) -> bool {
        self.find_wither_pattern(
            horizon_client::block_pattern::WITHER_BASE,
            [head.0, head.1, head.2],
        )
        .is_some()
    }
    fn dispense_carved_pumpkin(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        if self.res.facts().is_air(self.block_at(target))
            && self.can_spawn_golem([target.0, target.1, target.2])
        {
            if let Some(pumpkin) = self
                .pack
                .assets
                .registry
                .default_state("minecraft:carved_pumpkin")
            {
                let head = [target.0, target.1, target.2];
                self.set_golem_head(head, pumpkin)?;
                self.post_block_game_event("minecraft:block_place", head, None, None);
            }
            return Ok((shrink(stack), CLICK));
        }
        let mut stack = stack;
        let equipped = self.dispense_equipment(pos, facing, &mut stack);
        Ok((
            Some(stack).filter(|s| s.count > 0),
            if equipped { CLICK } else { FAIL },
        ))
    }
    /// `ShulkerBoxDispenseBehavior`: place it like a `DirectionalPlaceContext`.
    fn dispense_shulker_box(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
        slot: Option<u16>,
    ) -> Result<Dispensed> {
        let front = offset(pos, facing);
        let below_empty = self
            .res
            .facts()
            .is_air(self.block_at((front.0, front.1 - 1, front.2)));
        let clicked_face = if below_empty { facing } else { Direction::Up };
        let ctx = PlaceContext {
            clicked_pos: Self::pos_of(front),
            face: clicked_face,
            hit: Vec3::new(
                f64::from(front.0) + 0.5,
                f64::from(front.1),
                f64::from(front.2) + 0.5,
            ),
            inside: false,
            source: PlacementSource::Directional { direction: facing },
            item: stack.item.to_string(),
            can_use_game_master_blocks: false,
        };
        let mut review = PlacementReview::Unasked;
        if mod_api::__private::listened(mod_api::HookId::EntityPlace) {
            review = self
                .with_placed_stack(&stack, |b, level, ticks| {
                    b.review_placement(level, ticks, &ctx)
                })
                .map_or(PlacementReview::Nothing, PlacementReview::Reviewed);
        }
        if let PlacementReview::Reviewed(reviewed) = &review {
            let preview = reviewed.plan;
            let against = ctx.placed_against_pos(preview.pos);
            let against = self.world.block(against.x, against.y, against.z);
            let mut canceled = false;
            self.native_entity_place(
                None,
                preview.pos,
                preview.state,
                against,
                mod_api::Placement::Single,
                &mut canceled,
            );
            if canceled {
                return Ok((Some(stack), FAIL));
            }
        }
        let outcome = self.place_reviewed(&ctx, &stack, &review);
        let PlaceOutcome::Placed { pos: placed, state } = outcome else {
            self.process_level_events()?;
            return Ok((Some(stack), FAIL));
        };
        let target = (placed.x, placed.y, placed.z);
        let state = self.apply_item_block_state([target.0, target.1, target.2], state, &stack)?;
        if !self.world.block_entities.stateful_entity(state.0)
            && let Some(entity) = self.new_block_entity_for_state(state)
        {
            self.world.block_entities.insert(target, entity);
        }
        self.apply_placed_item([target.0, target.1, target.2], &stack, false);
        self.block_set_placed_by_at(placed, None, Some(&stack));
        self.block_item_placed(&stack, None, placed, &ctx);
        self.process_level_events()?;
        if stack.count == 1
            && let Some(slot) = slot
            && self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on())
        {
            use horizon_core::provenance::{Actor, Location};
            self.provenance_place_shulker(
                [target.0, target.1, target.2],
                Location::Block {
                    dim: horizon_client::lan::provenance::dimension_id(self.dim.id()),
                    pos: [pos.0, pos.1, pos.2],
                    slot,
                },
                stack.clone(),
                Actor::Server,
            );
        }
        Ok((shrink(stack), CLICK))
    }

    // ---- bottles, glowstone, shears, brush, honeycomb ----

    /// `FillBottleDispenseBehavior.playSuccessSound`: the fill sound half a
    /// block out of the front, in place of the click.
    fn bottle_fill_sound(&mut self, pos: Pos, facing: Direction) {
        let s = step(facing);
        let c = Self::center(pos);
        self.audio.play(
            "minecraft:item.bottle.fill",
            Some([
                c[0] + 0.5 * f64::from(s[0]),
                c[1] + 0.5 * f64::from(s[1]),
                c[2] + 0.5 * f64::from(s[2]),
            ]),
            1.0,
            1.0,
        );
    }
    fn dispense_glass_bottle(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(target);
        let name = self.dispenser_block_name(target);
        let honey = self
            .prop(state, "honey_level")
            .and_then(|v| v.parse::<i32>().ok());
        if self.in_block_tag("minecraft:beehives", &name)
            && let Some(level) = honey
            && level >= 5
        {
            // releaseBeesAndResetHoneyLevel.
            if let Some(reset) = self.with_props(state, &[("honey_level", "0")]) {
                self.level_set([target.0, target.1, target.2], reset)?;
            }
            self.dispenser_empty_hive(target, state);
            let bottle = ItemStack::new("minecraft:honey_bottle", 1);
            self.post_block_game_event("minecraft:fluid_pickup", [pos.0, pos.1, pos.2], None, None);
            let left = self.consume_with_remainder(pos, facing, stack, bottle);
            self.bottle_fill_sound(pos, facing);
            return Ok((left, 0));
        }
        if self.water_at(target) {
            let water = ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water");
            self.post_block_game_event("minecraft:fluid_pickup", [pos.0, pos.1, pos.2], None, None);
            let left = self.consume_with_remainder(pos, facing, stack, water);
            self.bottle_fill_sound(pos, facing);
            return Ok((left, 0));
        }
        // The chain's next behaviour is drop_item.
        Ok((self.default_execute(pos, facing, stack), CLICK))
    }
    fn dispense_glowstone(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(target);
        if &*self.dispenser_block_name(target) == "minecraft:respawn_anchor" {
            let charge = self
                .prop(state, "charges")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0);
            if charge != 4 {
                if let Some(next) =
                    self.with_props(state, &[("charges", &(charge + 1).to_string())])
                {
                    self.level_set([target.0, target.1, target.2], next)?;
                    // RespawnAnchorBlock.charge: Context.of(null, newState).
                    self.post_block_game_event(
                        "minecraft:block_change",
                        [target.0, target.1, target.2],
                        None,
                        Some(next),
                    );
                }
                self.audio.play(
                    "minecraft:block.respawn_anchor.charge",
                    Some(Self::center(target)),
                    1.0,
                    1.0,
                );
                return Ok((shrink(stack), CLICK));
            }
            return Ok((Some(stack), FAIL));
        }
        Ok((self.default_execute(pos, facing, stack), CLICK))
    }
    fn dispense_shears(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let sheared = self.shear_beehive(target)? || self.shear_entity(target)?;
        if sheared {
            return Ok((self.hurt_and_break(stack, 1), CLICK));
        }
        Ok((Some(stack), FAIL))
    }
    /// The bees of a hive a dispenser harvested come out (`BEE_RELEASED`:
    /// not at night nor in the rain), through the front of its old state.
    fn dispenser_empty_hive(&mut self, target: Pos, old: BlockStateId) {
        let facing = self.prop(old, "facing");
        self.empty_hive(
            [target.0, target.1, target.2],
            horizon_client::beehive::facing_step(facing.as_deref()),
            horizon_client::beehive::Release::BeeReleased,
        );
    }
    fn shear_beehive(&mut self, target: Pos) -> Result<bool> {
        let state = self.block_at(target);
        let name = self.dispenser_block_name(target);
        let level = self
            .prop(state, "honey_level")
            .and_then(|v| v.parse::<i32>().ok());
        if !self.in_block_tag("minecraft:beehives", &name) || level.is_none_or(|l| l < 5) {
            return Ok(false);
        }
        self.audio.play(
            "minecraft:block.beehive.shear",
            Some(Self::center(target)),
            1.0,
            1.0,
        );
        // BeehiveBlock.dropHoneycomb (harvest/beehive), then
        // releaseBeesAndResetHoneyLevel and the shear event.
        let p = [target.0, target.1, target.2];
        for stack in self.sequence_loot(
            "minecraft:harvest/beehive",
            "minecraft:harvest/beehive",
            None,
            Self::center(target),
        ) {
            self.pop_resource(p, stack);
        }
        if let Some(reset) = self.with_props(state, &[("honey_level", "0")]) {
            self.level_set(p, reset)?;
        }
        self.dispenser_empty_hive(target, state);
        self.post_block_game_event("minecraft:shear", p, None, None);
        Ok(true)
    }
    /// `LootTable.getRandomItems` of `table` in the context of `parent`: the
    /// draws come from `parent`'s server random sequence when it names one (a
    /// nested `loot_table` entry shares its parent's context), else the level's.
    /// `origin` is the block's centre or the mob's position.
    pub(super) fn sequence_loot(
        &mut self,
        parent: &str,
        table: &str,
        held: Option<&ItemStack>,
        origin: [f64; 3],
    ) -> Vec<ItemStack> {
        let place = self.loot_place_at(origin, None);
        horizon_world::loot::with_native_loot_place(place, || {
            self.sequence_loot_here(parent, table, held)
        })
    }
    /// `sequence_loot` in the place its caller set around it.
    fn sequence_loot_here(
        &mut self,
        parent: &str,
        table: &str,
        held: Option<&ItemStack>,
    ) -> Vec<ItemStack> {
        match world_items!(self).loot_sequence(parent) {
            Some(sequence) => {
                let random = self.rand_sequences.get(&sequence, self.level.seed);
                world_items!(self).loot_table_from(table, false, held, random)
            }
            None => world_items!(self).loot_table(table, false, held, &mut self.world.random),
        }
    }
    /// `sequence_loot` at a clicked block: `Block.dropFromBlockInteractLootTable`
    /// binds the pre-change block state, so a `block_interact` table's
    /// `block_state_property`/`match_block` conditions match the clicked block
    /// instead of an empty one.
    pub(super) fn sequence_loot_block(
        &mut self,
        parent: &str,
        table: &str,
        held: Option<&ItemStack>,
        state: BlockStateId,
    ) -> Vec<ItemStack> {
        let block = self.pack.assets.registry.state(state).cloned();
        let (name, properties) = match block {
            Some(block) => (block.name, block.properties),
            None => (String::new(), Default::default()),
        };
        match world_items!(self).loot_sequence(parent) {
            Some(sequence) => {
                let random = self.rand_sequences.get(&sequence, self.level.seed);
                world_items!(self).loot_table_from_block(
                    table,
                    false,
                    held,
                    &name,
                    &properties,
                    random,
                )
            }
            None => world_items!(self).loot_table_from_block(
                table,
                false,
                held,
                &name,
                &properties,
                &mut self.world.random,
            ),
        }
    }
    /// `LivingEntity.dropFromEntityInteractLootTable`:
    /// `LootTable.getRandomItems` of `table` under
    /// `LootContextParamSets.ENTITY_INTERACT` — `target` as TARGET_ENTITY,
    /// `interacting` as INTERACTING_ENTITY (none for a dispenser, whose
    /// null brusher vanilla passes), `held` as TOOL, and no THIS_ENTITY
    /// and no ORIGIN — from the table's random sequence when it names
    /// one, else the level's. Without loot data to test entities
    /// against, the plain roll stands.
    pub(super) fn sequence_loot_entity_interact(
        &mut self,
        table: &str,
        held: Option<&ItemStack>,
        target: Option<&horizon_world::loot::LootEntity>,
        interacting: Option<&horizon_world::loot::LootEntity>,
    ) -> Vec<ItemStack> {
        let place = self.hit_place(None);
        horizon_world::loot::with_native_loot_place(place, || {
            self.entity_interact_loot_here(table, held, target, interacting)
        })
    }
    fn entity_interact_loot_here(
        &mut self,
        table: &str,
        held: Option<&ItemStack>,
        target: Option<&horizon_world::loot::LootEntity>,
        interacting: Option<&horizon_world::loot::LootEntity>,
    ) -> Vec<ItemStack> {
        let Some(data) = horizon_client::structure_blocks::loot_data(
            &self.options.resources,
            &self.pack_files(),
            self.res.item_defaults(),
        ) else {
            return self.sequence_loot_here(table, table, held);
        };
        let matcher = |predicate: &serde_json::Value, entity: &horizon_world::loot::LootEntity| {
            data.entity_matches(predicate, Some(entity))
        };
        let items = world_items!(self);
        let mut drops = match items.loot_sequence(table) {
            Some(sequence) => {
                let random = self.rand_sequences.get(&sequence, self.level.seed);
                items.loot_table_entity_interact(table, held, target, interacting, &matcher, random)
            }
            None => {
                let random = &mut self.world.random;
                items.loot_table_entity_interact(table, held, target, interacting, &matcher, random)
            }
        };
        self.search_drop_maps(&mut drops, None, false);
        drops
    }
    /// `Entity.spawnAtLocation(level, stack, offset)`: an item at the entity's
    /// feet plus the offset, moving as `new ItemEntity` makes it.
    pub(super) fn spawn_at_location(
        &mut self,
        at: Vec3,
        y_offset: f64,
        stack: ItemStack,
    ) -> Option<(u32, [f64; 3])> {
        self.spawn_item_own(stack, [at.x, at.y + y_offset, at.z], 10)
    }
    /// `MushroomCow.shear`: `player` is who sheared it, none for a dispenser.
    pub(super) fn shear_mooshroom(&mut self, index: usize, player: Option<u128>, tool: &ItemStack) {
        let old = self.mobs[index].clone();
        let at = old.position;
        let height = f64::from(old.height());
        let table = if old.extra.variant == 1 {
            "minecraft:shearing/mooshroom/brown"
        } else {
            "minecraft:shearing/mooshroom/red"
        };
        // shear: level.playSound(null, this, MOOSHROOM_SHEAR, source, 1, 1),
        // PLAYERS for a player's shears and BLOCKS for a dispenser's.
        let source = if player.is_some() {
            SoundSource::Players
        } else {
            SoundSource::Blocks
        };
        let shear = LevelSound::new(
            "minecraft:entity.mooshroom.shear",
            [at.x, at.y, at.z],
            1.0,
            1.0,
        )
        .in_source(source);
        self.play_bound_sound(shear, old.id, None);
        self.convert_to(
            &old,
            "minecraft:cow",
            horizon_client::mobs::conversion::Params {
                keep_equipment: false,
                preserve_can_pick_up_loot: false,
            },
            false,
            |game, _| {
                game.mooshroom_shear_puff([at.x, at.y, at.z], height);
                let mut drops = game.sequence_loot(
                    "minecraft:shearing/mooshroom",
                    table,
                    Some(tool),
                    [at.x, at.y, at.z],
                );
                game.native_use_drops(
                    table,
                    [at.x, at.y, at.z],
                    None,
                    Some((old.id, "minecraft:mooshroom")),
                    player,
                    Some(tool),
                    &mut drops,
                );
                for stack in drops {
                    for _ in 0..stack.count {
                        game.spawn_item_own(
                            ItemStack {
                                count: 1,
                                ..stack.clone()
                            },
                            [at.x, at.y + height, at.z],
                            0,
                        );
                    }
                }
            },
        );
    }
    /// `ShearsDispenseItemBehavior.tryShearEntity`: the first live, ready
    /// `Shearable` in the block is sheared (an entity part's `IShearable` answer comes first).
    pub(super) fn shear_entity(&mut self, target: Pos) -> Result<bool> {
        let shears = ItemStack::new("minecraft:shears", 1);
        for t in self.targets_at(target) {
            // Entity.shearOffAllLeashConnections comes first, for any entity.
            if self.shear_off_leashes(t) {
                return Ok(true);
            }
            let Target::Mob(i) = t else { continue };
            let (entity_id, kind) = (self.mobs[i].id, self.mobs[i].kind.id.clone());
            if !self.shear_mob(i, &shears) {
                continue;
            }
            self.native_block_shear_entity(
                self.dim.id(),
                [target.0, target.1, target.2],
                entity_id,
                &kind,
            );
            self.post_block_game_event(
                "minecraft:shear",
                [target.0, target.1, target.2],
                None,
                None,
            );
            return Ok(true);
        }
        Ok(false)
    }
    /// `ShearsDispenseItemBehavior.tryShearEntity` for one mob: the shearing of mob `i` with `shears`
    /// (`Shearable.shear`, its sounds, drops and state). False when the mob cannot be sheared now: not alive,
    /// a part that refuses, or a species or state that does not match.
    pub(in crate::game) fn shear_mob(&mut self, i: usize, shears: &ItemStack) -> bool {
        let part = self.part_shearable(i, None, shears);
        let m = &self.mobs[i];
        if !m.alive() || part.is_some_and(|(_, shearable)| !shearable) {
            return false;
        }
        let (at, entity_id) = (m.position, m.id);
        let sound_at = Some([at.x, at.y, at.z]);
        // shear(level, BLOCKS, tool): level.playSound(null, this, sound, BLOCKS, 1, 1).
        let shear_sound = |name: &'static str| {
            LevelSound::new(name, [at.x, at.y, at.z], 1.0, 1.0).in_source(SoundSource::Blocks)
        };
        match m.species() {
            _ if let Some((part, _)) = part => self.part_shear(i, part, None, shears),
            Species::SulfurCube if sulfur_cube::has_body(m) => {
                // SulfurCube.shear: the swallowed block comes out at the
                // passenger attachment, and nothing is swallowed for 5 s.
                let height = f64::from(m.height());
                let id = m.id;
                if let Some(body) = self.mobs[i].take_body_equipment() {
                    self.spawn_at_location(at, height, body);
                }
                // setItemSlot(BODY, EMPTY): an unequip.
                let ctx = self.who_context(Some(horizon_client::mobs::Who::Mob(id)), None);
                self.post_game_event("minecraft:unequip", [at.x, at.y, at.z], ctx);
                self.mobs[i].extra.ints[3] = sulfur_cube::PICKUP_TIMER;
                self.audio
                    .play("minecraft:entity.sulfur_cube.eject", sound_at, 1.0, 1.0);
            }
            Species::Sheep if !m.extra.sheared && !m.is_baby() => {
                let color = horizon_client::mobs::render::DYE_NAMES[m.extra.color as usize & 15];
                self.play_bound_sound(shear_sound("minecraft:entity.sheep.shear"), entity_id, None);
                let drops = self.sequence_loot(
                    "minecraft:shearing/sheep",
                    &format!("minecraft:shearing/sheep/{color}"),
                    Some(shears),
                    [at.x, at.y, at.z],
                );
                for stack in drops {
                    for _ in 0..stack.count {
                        let one = ItemStack {
                            count: 1,
                            ..stack.clone()
                        };
                        if let Some((id, _)) = self.spawn_at_location(at, 1.0, one) {
                            // Sheep.shear nudges each item with the sheep's own random.
                            let r = &mut self.mobs[i].random;
                            let push = [
                                f64::from((r.next_float() - r.next_float()) * 0.1),
                                f64::from(r.next_float() * 0.05),
                                f64::from((r.next_float() - r.next_float()) * 0.1),
                            ];
                            if let Some(item) = self.dropped_item_mut(id) {
                                item.velocity = Vec3::new(
                                    item.velocity.x + push[0],
                                    item.velocity.y + push[1],
                                    item.velocity.z + push[2],
                                );
                            }
                        }
                    }
                }
                self.mobs[i].extra.sheared = true;
            }
            Species::Bogged if !m.extra.sheared => {
                let height = f64::from(m.height());
                self.play_bound_sound(
                    shear_sound("minecraft:entity.bogged.shear"),
                    entity_id,
                    None,
                );
                let drops = self.sequence_loot(
                    "minecraft:shearing/bogged",
                    "minecraft:shearing/bogged",
                    Some(shears),
                    [at.x, at.y, at.z],
                );
                for stack in drops {
                    self.spawn_at_location(at, height, stack);
                }
                self.mobs[i].extra.sheared = true;
            }
            Species::SnowGolem if !m.extra.sheared => {
                let eye = m.eye_height();
                self.play_bound_sound(
                    shear_sound("minecraft:entity.snow_golem.shear"),
                    entity_id,
                    None,
                );
                self.mobs[i].extra.sheared = true;
                let drops = self.sequence_loot(
                    "minecraft:shearing/snow_golem",
                    "minecraft:shearing/snow_golem",
                    Some(shears),
                    [at.x, at.y, at.z],
                );
                for stack in drops {
                    self.spawn_at_location(at, eye, stack);
                }
            }
            // CopperGolem.shear: the antenna's flower drops 1.5 up.
            Species::CopperGolem if self.golem_shearable(i) => {
                self.play_bound_sound(
                    shear_sound("minecraft:entity.copper_golem.shear"),
                    entity_id,
                    None,
                );
                let antenna = self.mobs[i].saddle_item();
                let id = self.mobs[i].id;
                // setItemSlot(EQUIPMENT_SLOT_ANTENNA, EMPTY): an unequip.
                self.mobs[i].set_saddle(None);
                let ctx = self.who_context(Some(horizon_client::mobs::Who::Mob(id)), None);
                self.post_game_event("minecraft:unequip", [at.x, at.y, at.z], ctx);
                if let Some(antenna) = antenna {
                    self.spawn_at_location(at, 1.5, antenna);
                }
            }
            Species::Mooshroom if !m.is_baby() => {
                self.shear_mooshroom(i, None, shears);
            }
            _ => return false,
        }
        true
    }

    /// `Entity.shearOffAllLeashConnections(null)`: the entity's own lead and
    /// every lead held by it (within a 32 block box around its centre) drop;
    /// a shear game event at the entity and a snip at its block follow.
    fn shear_off_leashes(&mut self, t: Target) -> bool {
        use horizon_client::mobs::{Who, leash::Holder};
        let (holder, centre, own) = match t {
            Target::Mob(i) => {
                let m = &self.mobs[i];
                let b = m.bounds();
                (Holder::Mob(m.id), b.center(), Some(i))
            }
            Target::Player => {
                let Some(v) = self.player_view() else {
                    return false;
                };
                (Holder::Player, v.bounds.center(), None)
            }
            // A server's player holds leads but wears none (`Player` is not
            // `Leashable`). Their own turn drops the mobs and boats on their
            // lead and posts the shear game event without a source
            // (`dropAllLeashConnections(null)`); the snip, PLAYERS for a
            // player, plays at their block after it.
            Target::Guest(conn) => {
                let Some(at) = (self.lan.as_ref())
                    .and_then(|h| h.hub.guest(conn))
                    .map(|g| g.position)
                else {
                    return false;
                };
                let dropped = self.for_player(super::commands::Target::Guest(conn), |g| {
                    g.drop_all_leash_connections()
                });
                if dropped != Some(true) {
                    return false;
                }
                let block = at.map(|v| v.floor() + 0.5);
                self.audio
                    .play("minecraft:item.shears.snip", Some(block), 1.0, 1.0);
                return true;
            }
            Target::Stand(_) => return false,
        };
        let area = Aabb::new(centre, centre).inflate(Vec3::new(16.0, 16.0, 16.0));
        let mut leashed: Vec<(u32, usize)> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                !m.removed && m.extra.leash == Some(holder) && overlaps(m.bounds(), area)
            })
            .map(|(j, m)| (m.id, j))
            .collect();
        leashed.sort_unstable();
        let own_leashed = own.is_some_and(|i| self.mobs[i].extra.leash.is_some());
        if leashed.is_empty() && !own_leashed {
            return false;
        }
        // Leashable.dropLeash: a lead item at the leashed entity's feet.
        let drop = |game: &mut Self, j: usize| {
            if horizon_client::mobs::leash::remove(&mut game.mobs[j]).is_some() {
                let at = game.mobs[j].position;
                game.spawn_at_location(at, 0.0, ItemStack::new("minecraft:lead", 1));
            }
        };
        if let Some(i) = own.filter(|_| own_leashed) {
            drop(self, i);
        }
        for (_, j) in leashed {
            drop(self, j);
        }
        let (at, who) = match t {
            Target::Mob(i) => {
                let m = &self.mobs[i];
                (m.position, Who::Mob(m.id))
            }
            _ => (
                self.player.as_ref().map_or(Vec3::ZERO, |p| p.position),
                Who::Player,
            ),
        };
        let ctx = self.who_context(Some(who), None);
        self.post_game_event("minecraft:shear", [at.x, at.y, at.z], ctx);
        let block = [at.x.floor() + 0.5, at.y.floor() + 0.5, at.z.floor() + 0.5];
        self.audio
            .play("minecraft:item.shears.snip", Some(block), 1.0, 1.0);
        true
    }
    /// The brush behaviour: the first armadillo in front that `brushOffScute`s.
    fn dispense_brush(&mut self, pos: Pos, facing: Direction, stack: ItemStack) -> Dispensed {
        let target = offset(pos, facing);
        let armadillos: Vec<usize> = self
            .targets_at(target)
            .into_iter()
            .filter_map(|t| match t {
                Target::Mob(i) if self.mobs[i].species() == Species::Armadillo => Some(i),
                _ => None,
            })
            .collect();
        for i in armadillos {
            if self.mobs[i].is_baby() {
                continue;
            }
            let at = self.mobs[i].position;
            let (id, kind) = (self.mobs[i].id, self.mobs[i].kind.id.clone());
            let target = self.mob_loot_entity(&self.mobs[i]);
            let mut drops = self.sequence_loot_entity_interact(
                "minecraft:brush/armadillo",
                Some(&stack),
                Some(&target),
                None,
            );
            // The interact-drop route the player brush takes, with the
            // armadillo as its entity and no brusher: a dispenser has none.
            self.native_use_drops(
                "minecraft:brush/armadillo",
                [at.x, at.y, at.z],
                None,
                Some((id, &kind)),
                None,
                Some(&stack),
                &mut drops,
            );
            for d in drops {
                self.spawn_at_location(at, 0.0, d);
            }
            self.audio.play(
                "minecraft:entity.armadillo.brush",
                Some([at.x, at.y, at.z]),
                1.0,
                1.0,
            );
            let who = horizon_client::mobs::Who::Mob(self.mobs[i].id);
            let ctx = self.who_context(Some(who), None);
            self.post_game_event("minecraft:entity_interact", [at.x, at.y, at.z], ctx);
            return (self.hurt_and_break(stack, 16), CLICK);
        }
        (Some(stack), FAIL)
    }
    /// `SulfurCubeBlockDispenseItemBehavior.dispenseBlock`: the first sulfur
    /// cube in the block that `equipItem`s the stack swallows one.
    fn sulfur_cube_swallow(&mut self, target: Pos, stack: &ItemStack) -> bool {
        let cubes: Vec<usize> = self
            .targets_at(target)
            .into_iter()
            .filter_map(|t| match t {
                Target::Mob(i) if self.mobs[i].species() == Species::SulfurCube => Some(i),
                _ => None,
            })
            .collect();
        for i in cubes {
            let m = &self.mobs[i];
            // `SulfurCube.equipItem`: a baby or a primed cube declines, and
            // so does one already carrying this item.
            if m.is_baby() || sulfur_cube::primed(m) || m.extra.body_id() == Some(&*stack.item) {
                continue;
            }
            let (at, height) = (m.position, f64::from(m.height()));
            // The swallowed block comes out on top (the passenger attachment).
            if let Some(old) = self.mobs[i].take_body_equipment() {
                self.spawn_at_location(at, height, old);
            }
            let m = &mut self.mobs[i];
            m.extra.set_body_stack(Some(ItemStack {
                count: 1,
                ..stack.clone()
            }));
            // SulfurCube.equipItem: setItemSlotAndDropWhenKilled.
            horizon_client::mobs::finalize::guarantee_equipped_drop(
                m,
                horizon_items::equipment::BODY,
            );
            m.persistent = true;
            let (at, id) = (m.position, m.id);
            // setItemSlot(BODY, stack): a body item without `equippable`
            // posts UNEQUIP on every swallow, first or replacing (the
            // dispenser parity oracle records it for an empty-bodied cube).
            let ctx = self.who_context(Some(horizon_client::mobs::Who::Mob(id)), None);
            self.post_game_event("minecraft:unequip", [at.x, at.y, at.z], ctx);
            self.audio.play(
                "minecraft:entity.sulfur_cube.absorb",
                Some([at.x, at.y, at.z]),
                1.0,
                1.0,
            );
            return true;
        }
        false
    }
    fn dispense_honeycomb(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let state = self.block_at(target);
        // HoneycombItem.getWaxed, as the player's honeycomb waxes.
        let Some(waxed) = self.honeycomb_waxed(state) else {
            // The chain's next behaviour is drop_item.
            return Ok((self.default_execute(pos, facing, stack), CLICK));
        };
        self.level_set([target.0, target.1, target.2], waxed)?;
        self.post_block_game_event(
            "minecraft:block_change",
            [target.0, target.1, target.2],
            None,
            Some(waxed),
        );
        self.level_events
            .push(horizon_world::level::LevelEvent::LevelEvent {
                id: 3003,
                pos: Self::pos_of(target),
                data: 0,
                source: None,
            });
        self.process_level_events()?;
        self.audio.play(
            "minecraft:item.honeycomb.wax_on",
            Some(Self::center(target)),
            1.0,
            1.0,
        );
        Ok((shrink(stack), CLICK))
    }
    fn dispense_potion(
        &mut self,
        pos: Pos,
        facing: Direction,
        stack: ItemStack,
    ) -> Result<Dispensed> {
        let target = offset(pos, facing);
        let water = stack.potion() == Some("minecraft:water");
        let name = self.dispenser_block_name(target);
        if !water || !self.in_block_tag("minecraft:convertible_to_mud", &name) {
            // The chain's next behaviour is drop_item.
            return Ok((self.default_execute(pos, facing, stack), CLICK));
        }
        // The server picks the splash positions with the level random.
        for _ in 0..5 {
            let r = &mut self.world.random;
            let p = [
                f64::from(pos.0) + r.next_double(),
                f64::from(pos.1 + 1),
                f64::from(pos.2) + r.next_double(),
            ];
            self.particles
                .add(&ParticleOptions::simple(ParticleType::Splash), p, [0.0; 3]);
        }
        self.audio.play(
            "minecraft:item.bottle.empty",
            Some(Self::center(pos)),
            1.0,
            1.0,
        );
        self.post_block_game_event("minecraft:fluid_place", [pos.0, pos.1, pos.2], None, None);
        if let Some(mud) = self.pack.assets.registry.default_state("minecraft:mud") {
            self.level_set([target.0, target.1, target.2], mud)?;
        }
        let bottle = ItemStack::new("minecraft:glass_bottle", 1);
        Ok((
            self.consume_with_remainder(pos, facing, stack, bottle),
            CLICK,
        ))
    }
}
/// A tipped arrow's lasting effect at an eighth of the potion's duration
/// (`Arrow.doPostHurtEffects`).
pub(super) fn tipped_effect(stack: &ItemStack) -> Option<(&'static str, i32)> {
    stack
        .potion()
        .and_then(horizon_client::brewing::potion)
        .and_then(|def| {
            def.effects
                .iter()
                .find(|(id, _, _)| !horizon_client::brewing::effect(id).is_some_and(|e| e.instant))
                .map(|(id, duration, _)| {
                    (
                        horizon_client::brewing::namespaced(id),
                        (duration / 8).max(1),
                    )
                })
        })
}

#[cfg(test)]
#[path = "dispenser/decision_tests.rs"]
mod decision_tests;
#[cfg(test)]
#[path = "dispenser/tests.rs"]
mod tests;
