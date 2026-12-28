//! Declared block solidity (`BlockDefinitionProperties::calculate_solid`) and
//! declared boolean `waterlogged` liquid-container defaults for content overlays.
use super::{J, NewBlock, Result, SkylightRule};
use horizon_core::{
    geometry::VoxelShape,
    nbt::{self, Limits, Tag},
};
use horizon_mod_package::content::{Block, StateProperty};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::Path,
};

#[derive(Default)]
pub(super) struct TemplateRules {
    pub skylight_rules: BTreeMap<String, SkylightRule>,
    pub custom_dampening: BTreeSet<String>,
    pub liquid_blocks: BTreeSet<String>,
    pub state_is_water: Vec<bool>,
    pub solid_flags: BTreeMap<String, (bool, bool)>,
}

pub(super) fn read_template_rules(base: &Path) -> Result<TemplateRules> {
    let mut skylight_rules = BTreeMap::new();
    let mut custom_dampening = BTreeSet::new();
    let mut liquid_blocks = BTreeSet::new();
    let mut state_is_water = Vec::new();
    if base.join("block-behaviours.json").exists() {
        let behaviors = super::read_json(&base.join("block-behaviours.json"))?;
        let Some(J::Arr(blocks)) = behaviors.get("blocks") else {
            return Err("block-behaviours.json has no blocks".into());
        };
        for block in blocks {
            let (Some(J::Str(name)), Some(J::Arr(classes))) =
                (block.get("name"), block.get("class"))
            else {
                continue;
            };
            let classes: Vec<&str> = classes
                .iter()
                .filter_map(|class| match class {
                    J::Str(name) => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            if classes.contains(&"LiquidBlock") {
                liquid_blocks.insert(name.clone());
            }
            if let Some(rule) = classes.iter().find_map(|class| match *class {
                "BarrierBlock"
                | "CrossCollisionBlock"
                | "GlowLichenBlock"
                | "LightBlock"
                | "VegetationBlock"
                | "WallBlock" => Some(SkylightRule::Fluid),
                "BambooStalkBlock" | "HangingMossBlock" | "LiquidBlock" | "MossyCarpetBlock"
                | "PipeBlock" | "ShulkerBoxBlock" | "TintedGlassBlock" | "TransparentBlock"
                | "VineBlock" => Some(SkylightRule::Template),
                _ => None,
            }) {
                skylight_rules.insert(name.clone(), rule);
            }
            if classes
                .iter()
                .any(|class| matches!(*class, "LeavesBlock" | "TintedGlassBlock"))
            {
                custom_dampening.insert(name.clone());
            }
        }
        if let Some(J::Arr(states)) = behaviors.get("states") {
            state_is_water = states
                .iter()
                .map(|row| match row {
                    J::Arr(cols) => cols
                        .get(2)
                        .and_then(J::as_u32)
                        .and_then(|ord| horizon_world::fluid::FluidKind::ALL.get(ord as usize))
                        .is_some_and(|kind| {
                            matches!(
                                kind,
                                horizon_world::fluid::FluidKind::Water
                                    | horizon_world::fluid::FluidKind::FlowingWater
                            )
                        }),
                    _ => false,
                })
                .collect();
        }
    }
    let mut solid_flags = BTreeMap::new();
    let props_path = base.join("worldgen/blocks/block-properties.nbt");
    if props_path.exists() {
        let (named, _) = nbt::read_named(&fs::read(&props_path)?, Limits::tables())
            .map_err(|e| format!("worldgen/blocks/block-properties.nbt: {e}"))?;
        if let Some(Tag::Compound(entries)) = named.tag.get("blocks") {
            for (name, flags) in entries {
                if let (Ok(name), Tag::Byte(flags)) = (name.to_string(), flags) {
                    solid_flags.insert(name, (flags & 1 != 0, flags & 2 != 0));
                }
            }
        }
    }
    Ok(TemplateRules {
        skylight_rules,
        custom_dampening,
        liquid_blocks,
        state_is_water,
        solid_flags,
    })
}

pub(super) fn validate_waterlogged(
    decl: &Block,
    label: &str,
    states: &Range<u32>,
    rules: &TemplateRules,
) -> Result<bool> {
    let Some(prop) = decl.state_properties.get("waterlogged") else {
        return Ok(false);
    };
    if !matches!(prop, StateProperty::Boolean) {
        return Err(format!("{label}: state_properties.waterlogged must be boolean").into());
    }
    if rules.liquid_blocks.contains(&decl.template) {
        return Err(format!(
            "{label}: state_properties.waterlogged cannot be added to liquid template {}",
            decl.template
        )
        .into());
    }
    if !rules.state_is_water.is_empty()
        && states.clone().all(|id| {
            rules
                .state_is_water
                .get(id as usize)
                .copied()
                .unwrap_or(false)
        })
    {
        return Err(format!(
            "{label}: state_properties.waterlogged cannot be added to all-water template {}",
            decl.template
        )
        .into());
    }
    Ok(true)
}

fn declared_solid(force_solid_on: bool, force_solid_off: bool, shape: &VoxelShape) -> bool {
    horizon_world::block_properties::BlockDefinitionProperties {
        force_solid_on,
        force_solid_off,
        replaceable: false,
        liquid: false,
        can_occlude: false,
    }
    .calculate_solid(Some(shape))
}

fn is_wet_combo(combo: &[(String, String)]) -> bool {
    combo
        .iter()
        .any(|(name, value)| name == "waterlogged" && value == "true")
}

fn water_fluid_ordinal() -> u64 {
    horizon_world::fluid::FluidKind::ALL
        .iter()
        .position(|kind| *kind == horizon_world::fluid::FluidKind::Water)
        .expect("FluidKind::Water in FluidKind::ALL") as u64
}

pub(super) fn patch_facts(blocks: &[NewBlock<'_>], doc: &mut J) {
    let Some(J::Arr(list)) = doc.at("states") else {
        return;
    };
    for b in blocks {
        if !b.declared_waterlogged {
            continue;
        }
        for (index, (_, combo)) in b.state_combinations().enumerate() {
            if is_wet_combo(combo)
                && let Some(J::Arr(row)) = list.get_mut(b.rename.first as usize + index)
                && matches!(row.get(2), Some(J::Bool(_)))
            {
                row[2] = J::Bool(true);
            }
        }
    }
}

/// The faces that hold other blocks up follow the declared shape, not the template's: vanilla's
/// `getBlockSupportShape` is the collision shape.
fn patch_sturdy_faces(b: &NewBlock<'_>, state_rows: &mut [J]) -> Result<()> {
    let Some(shapes) = b.collision_shapes.as_ref().or(b.shapes.as_ref()) else {
        return Ok(());
    };
    for (index, shape) in shapes.iter().enumerate() {
        if let Some(J::Arr(row)) = state_rows.get_mut(b.rename.first as usize + index)
            && let Some(J::Num(sturdy)) = row.get_mut(0)
            && let Some(bits) = sturdy.as_u64()
        {
            let [full, center, rigid] =
                horizon_world::block_support::sturdy_faces(shape).map_err(|e| e.to_string())?;
            let faces = u64::from(full) | u64::from(center) << 6 | u64::from(rigid) << 12;
            *sturdy = (bits & !0x3_ffff | faces).into();
        }
    }
    Ok(())
}

pub(super) fn patch_behaviours_states(blocks: &[NewBlock<'_>], doc: &mut J) -> Result<()> {
    let Some(J::Arr(state_rows)) = doc.at("states") else {
        return Ok(());
    };
    let water_ord = water_fluid_ordinal();
    let water_amount = u64::from(horizon_world::fluid::FluidState::WATER.amount());
    let water_falling = horizon_world::fluid::FluidState::WATER.falling();
    for b in blocks {
        patch_sturdy_faces(b, state_rows)?;
        if let Some(shapes) = b.collision_shapes.as_ref().or(b.shapes.as_ref()) {
            for (index, shape) in shapes.iter().enumerate() {
                if let Some(J::Arr(row)) = state_rows.get_mut(b.rename.first as usize + index)
                    && let Some(J::Num(flags)) = row.get_mut(1)
                    && let Some(bits) = flags.as_u64()
                {
                    let solid = declared_solid(b.force_solid_on, b.force_solid_off, shape);
                    let updated = if solid { bits | 1 } else { bits & !1 };
                    *flags = updated.into();
                }
            }
        }
        if let Some(conductor) = b.decl.properties.redstone_conductor {
            let bit = u64::from(horizon_world::level::data::state_flags::CONDUCTOR);
            let first = b.rename.first as usize;
            if let Some(slice) = state_rows.get_mut(first..first + b.order.len()) {
                for row in slice {
                    if let J::Arr(cols) = row
                        && let Some(J::Num(flags)) = cols.get_mut(1)
                        && let Some(bits) = flags.as_u64()
                    {
                        let updated = if conductor { bits | bit } else { bits & !bit };
                        *flags = updated.into();
                    }
                }
            }
        }
        if b.declared_waterlogged {
            for (index, (_, combo)) in b.state_combinations().enumerate() {
                if is_wet_combo(combo)
                    && let Some(J::Arr(row)) = state_rows.get_mut(b.rename.first as usize + index)
                    && row.len() >= 5
                {
                    row[2] = J::Num(water_ord.into());
                    row[3] = J::Num(water_amount.into());
                    row[4] = J::Bool(water_falling);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn patch_behaviours_block(b: &NewBlock<'_>, v: &mut J) {
    // A declared shape doesn't change as the template's may (a shulker box, scaffolding), so the
    // cached faces answer for it.
    if b.collision_shapes.is_some() || b.shapes.is_some() {
        v.set("dynamic_shape", J::Bool(false));
    }
    if !b.declared_waterlogged {
        return;
    }
    match v.get_mut("interfaces") {
        Some(J::Arr(ifaces)) => {
            if !ifaces
                .iter()
                .any(|i| i.as_str() == Some("SimpleWaterloggedBlock"))
            {
                ifaces.push(J::Str("SimpleWaterloggedBlock".into()));
            }
        }
        _ => {
            v.set(
                "interfaces",
                J::Arr(vec![J::Str("SimpleWaterloggedBlock".into())]),
            );
        }
    }
    let mut fields = v
        .get("fields")
        .cloned()
        .unwrap_or(J::Obj(Default::default()));
    fields.set("declaredWaterlogged", J::Bool(true));
    v.set("fields", fields);
}

pub(super) fn patch_mob_data(blocks: &[NewBlock<'_>], doc: &mut J) {
    let Some(J::Arr(list)) = doc.at("states") else {
        return;
    };
    for b in blocks {
        if let Some(conductor) = b.decl.properties.redstone_conductor {
            let bit = u64::from(crate::mobs::data::REDSTONE_CONDUCTOR);
            let first = b.rename.first as usize;
            if let Some(slice) = list.get_mut(first..first + b.order.len()) {
                for row in slice {
                    if let J::Arr(cols) = row
                        && let Some(J::Num(flags)) = cols.get_mut(1)
                        && let Some(bits) = flags.as_u64()
                    {
                        let updated = if conductor { bits | bit } else { bits & !bit };
                        *flags = updated.into();
                    }
                }
            }
        }
        if !b.declared_waterlogged {
            continue;
        }
        for (index, (_, combo)) in b.state_combinations().enumerate() {
            if is_wet_combo(combo)
                && let Some(J::Arr(row)) = list.get_mut(b.rename.first as usize + index)
            {
                if row.first().and_then(J::as_str) == Some("OPEN") {
                    row[0] = J::Str("WATER".into());
                }
                if let Some(J::Num(flags)) = row.get_mut(1)
                    && let Some(bits) = flags.as_u64()
                {
                    // Set WATER (2) and clear VALID_EMPTY_SPAWN (128).
                    *flags = ((bits | 2) & !128).into();
                }
            }
        }
    }
}

pub(super) fn patch_block_flags(blocks: &[NewBlock<'_>], doc: &mut J) {
    let Some(J::Arr(list)) = doc.at("") else {
        return;
    };
    for b in blocks {
        if !b.declared_waterlogged {
            continue;
        }
        for (index, (_, combo)) in b.state_combinations().enumerate() {
            if is_wet_combo(combo)
                && let Some(J::Arr(row)) = list.get_mut(b.rename.first as usize + index)
                && matches!(row.get(1), Some(J::Bool(_)))
            {
                row[1] = J::Bool(true);
            }
        }
    }
}
