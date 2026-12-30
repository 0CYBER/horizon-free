//! Selection and execution of the ordered 26.4 dispense methods.
use super::*;
use horizon_client::dispense_behavior::{self, Behavior, Behaviors};
use horizon_client_core::identifier::parse_identifier;
use horizon_core::nbt::Tag;

impl Game<'_> {
    fn dispense_behaviors(&self) -> &Behaviors {
        self.world_tables.as_ref().map_or_else(
            || &self.res.rest().dispense_behaviors,
            |tables| &tables.bound.dispense_behaviors,
        )
    }

    /// `DispenseBehavior.CODEC`: a holder in this world's registry or a direct list.
    pub(in crate::game) fn decode_dispense_behavior(
        &self,
        value: &Tag,
    ) -> std::result::Result<Arc<[Behavior]>, String> {
        if let Tag::String(name) = value {
            let name = name.to_string_lossy();
            return parse_identifier(&name)
                .and_then(|id| self.dispense_behaviors().get(&id).cloned())
                .ok_or_else(|| format!("unknown dispense_behavior {name}"));
        }
        let methods = dispense_behavior::inline(value)?;
        dispense_behavior::check_references(&methods, self.items(), self.transformers())?;
        Ok(methods.into())
    }

    pub(in crate::game) fn stack_dispense_behaviors(&self, stack: &ItemStack) -> Arc<[Behavior]> {
        stack
            .component("minecraft:dispense_behavior", self.items())
            .and_then(|value| self.decode_dispense_behavior(&value).ok())
            .unwrap_or_default()
    }

    /// `DispenserBlock.getDispenseMethods`: a disabled item always drops. A missing
    /// component, including an explicit removal, leaves an empty list.
    pub(super) fn dispense_methods(&self, stack: &ItemStack) -> Arc<[Behavior]> {
        if !self.item_enabled(&stack.item) {
            return Arc::from([Behavior::DropItem]);
        }
        let methods = self.stack_dispense_behaviors(stack);
        // Native item parts may supply shears or bucket behavior. Leave an explicit
        // stack patch and the world's replacements of existing holders intact.
        if stack.data().is_some_and(|data| {
            data.other("minecraft:dispense_behavior").is_some()
                || data.other("!minecraft:dispense_behavior").is_some()
        }) {
            return methods;
        }
        let shears = self.stack_shears(stack, ability::SHEARS_HARVEST);
        let holder = if shears != (&*stack.item == "minecraft:shears") {
            if shears {
                "minecraft:shears"
            } else {
                "minecraft:default"
            }
        } else if self.dispenses_as_filled_bucket(&stack.item) {
            "minecraft:filled_bucket"
        } else {
            return methods;
        };
        self.dispense_behaviors()
            .get(holder)
            .cloned()
            .unwrap_or_default()
    }

    /// `DropperBlock.getDispenseMethods` ignores the stack's own component.
    pub(in crate::game) fn dropper_methods(&self) -> Arc<[Behavior]> {
        self.dispense_behaviors()
            .get("minecraft:dropper")
            .cloned()
            .unwrap_or_default()
    }

    /// `DispenseBehavior.dispense`: pass the item to each method until one
    /// succeeds or explicitly stops. Only that method plays its effects.
    pub(in crate::game) fn run_dispense_methods(
        &mut self,
        pos: Pos,
        facing: Direction,
        mut stack: ItemStack,
        slot: Option<u16>,
        methods: &[Behavior],
    ) -> Result<Option<ItemStack>> {
        use Behavior::*;
        for method in methods {
            // A native hook can empty the stack and still pass (e.g. failed
            // growth). Exhaust the list with the usual failure effects.
            if stack.count == 0 {
                break;
            }
            let result = match method {
                BrushArmadillo => self.dispense_brush(pos, facing, stack),
                ChargeRespawnAnchor => self.dispense_glowstone(pos, facing, stack)?,
                ConvertToMud => self.dispense_potion(pos, facing, stack)?,
                DropItem => Success(self.default_execute(pos, facing, stack)),
                EmptyBucket => self.dispense_filled_bucket(pos, facing, stack)?,
                Equip => {
                    if self.dispense_equipment(pos, facing, &mut stack) {
                        Success((stack.count > 0).then_some(stack))
                    } else {
                        Pass(stack)
                    }
                }
                EquipChest => self.dispense_chest(pos, facing, stack),
                EquipSulfurCube => {
                    if self
                        .items()
                        .item_tags
                        .get("minecraft:sulfur_cube_swallowable")
                        .is_some_and(|tag| tag.contains(&*stack.item))
                        && self.sulfur_cube_swallow(offset(pos, facing), &stack)
                    {
                        Success(shrink(stack))
                    } else {
                        Pass(stack)
                    }
                }
                FillBottle => self.dispense_glass_bottle(pos, facing, stack)?,
                FillBucket => self.dispense_empty_bucket(pos, facing, stack)?,
                GrowPlant => self.dispense_bone_meal(pos, facing, stack)?,
                Ignite => self.dispense_flint_and_steel(pos, facing, stack)?,
                InsertIntoContainer => self.dispenser_insert(pos, facing, stack, slot),
                PlaceArmorStand => self.dispense_armor_stand(pos, facing, stack),
                PlaceBoat => self.dispense_boat(pos, facing, stack),
                PlaceMinecart => self.dispense_minecart(pos, facing, stack),
                PlaceBlock => self.dispense_place_block(pos, facing, stack, slot)?,
                Shear => self.dispense_shears(pos, facing, stack)?,
                ShootProjectile(config) => self.dispense_projectile(pos, facing, stack, config),
                SpawnGolemFromCarvedPumpkin => self.dispense_carved_pumpkin(pos, facing, stack)?,
                SpawnMob => self.dispense_spawn_egg(pos, facing, stack)?,
                SpawnTnt => self.dispense_tnt(pos, facing, stack),
                SpawnWitherFromWitherSkeletonSkull => {
                    self.dispense_wither_skull(pos, facing, stack)?
                }
                TransformBlock(id) => self.dispense_transform(pos, facing, stack, id)?,
            };
            // A container accepts or refuses silently. Either stops the list.
            let silent = matches!(method, InsertIntoContainer);
            match result {
                Pass(next) => stack = next,
                Success(left) => {
                    if silent {
                        return Ok(left);
                    }
                    self.dispenser_event(2000, pos, data_value(facing));
                    match method {
                        Ignite => self.flint_sound(offset(pos, facing)),
                        FillBottle => self.bottle_fill_sound(pos, facing),
                        ShootProjectile(config) => self.projectile_sound(pos, facing, config),
                        _ => self.dispenser_event(CLICK, pos, 0),
                    }
                    return Ok(left);
                }
                Stop(stack) => {
                    if !silent {
                        self.dispenser_event(2000, pos, data_value(facing));
                        self.failed_dispense(pos, &stack);
                    }
                    return Ok(Some(stack));
                }
                Cancelled(stack) => {
                    self.dispenser_event(2000, pos, data_value(facing));
                    self.dispenser_event(CLICK, pos, 0);
                    return Ok(Some(stack));
                }
            }
        }
        // Exhaustion plays these in the opposite order to a stopping failure.
        self.failed_dispense(pos, &stack);
        self.dispenser_event(2000, pos, data_value(facing));
        Ok((stack.count > 0).then_some(stack))
    }

    fn failed_dispense(&mut self, pos: Pos, stack: &ItemStack) {
        self.native_block_failed_dispense(self.dim.id(), [pos.0, pos.1, pos.2], &stack.item);
        self.dispenser_event(FAIL, pos, 0);
    }
}
