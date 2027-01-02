use super::*;

/// Resolve a native bucket after reading appearance files but before validating item ids.
pub fn native_world_bucket(
    mods: &[ContentMod],
    fluid: &FluidLook,
) -> Result<Option<horizon_mod_package::content::Item>> {
    let Some(mut bucket) = fluid.world_bucket() else {
        return Ok(None);
    };
    if fluid.bucket_item.is_none()
        && let Some(id) = mods
            .iter()
            .flat_map(|m| &m.content.fluids)
            .find(|look| look.id == fluid.id)
            .and_then(|look| look.bucket_item.as_ref())
    {
        if id.split_once(':').map(|p| p.0) != fluid.id.split_once(':').map(|p| p.0) {
            return Err(format!(
                "{}: bucket_item {id} must be in the fluid namespace",
                fluid.id
            )
            .into());
        }
        bucket.id.clone_from(id);
    }
    Ok(Some(bucket))
}

/// What a fluid that sets any of the entity fields does to entities, water's value for each one
/// left out; none when it sets none.
pub(super) fn entity_rules(
    world: &horizon_mod_package::content::WorldFluid,
) -> Option<horizon_world::fluid::EntityFluidRules> {
    let water = horizon_world::fluid::EntityFluidRules::default();
    let set = world.motion_scale.is_some()
        || world.fall_distance_modifier.is_some()
        || [
            world.can_push_entity,
            world.can_swim,
            world.can_drown,
            world.can_extinguish,
        ]
        .iter()
        .any(Option::is_some);
    set.then(|| horizon_world::fluid::EntityFluidRules {
        motion_scale: world.motion_scale.unwrap_or(water.motion_scale),
        can_push_entity: world.can_push_entity.unwrap_or(water.can_push_entity),
        can_swim: world.can_swim.unwrap_or(water.can_swim),
        can_drown: world.can_drown.unwrap_or(water.can_drown),
        can_extinguish: world.can_extinguish.unwrap_or(water.can_extinguish),
        fall_distance_modifier: world
            .fall_distance_modifier
            .unwrap_or(water.fall_distance_modifier),
    })
}

/// Hands the mods' fluid reactions, already checked, to the simulation.
pub(super) fn set_fluid_interactions(mods: &[ContentMod]) {
    use horizon_mod_package::content::FluidContact as Contact;
    use horizon_world::fluid_interactions::{
        FluidContact, FluidInteraction, FluidNeighbour, set_fluid_interactions,
    };
    let declared = mods.iter().flat_map(|m| &m.content.fluid_interactions);
    set_fluid_interactions(
        declared
            .filter_map(|rule| {
                let fluid = rule.fluid.clone().map(FluidNeighbour::Fluid);
                Some(FluidInteraction {
                    source: rule.source.clone(),
                    contact: match rule.contact {
                        Contact::Side => FluidContact::Side,
                        Contact::Down => FluidContact::Down,
                    },
                    with: fluid.or_else(|| rule.block.clone().map(FluidNeighbour::Block))?,
                    result: rule.result.clone(),
                    flowing_result: rule.flowing_result.clone(),
                })
            })
            .collect(),
    );
}

/// Joins the world fluids native mods declare in code to the content mods of their namespaces:
/// a fluid's file, if it has one, keeps saying how it looks and what it does to entities, which
/// the code form can't.
pub fn accept_world_fluids(mods: &mut [ContentMod], fluids: &[FluidLook]) {
    for fluid in fluids {
        let namespace = fluid.id.split_once(':').map_or("", |(ns, _)| ns);
        let Some(owner) = mods
            .iter_mut()
            .find(|m| m.content.namespaces.iter().any(|owned| owned == namespace))
        else {
            continue;
        };
        match owner.content.fluids.iter_mut().find(|f| f.id == fluid.id) {
            Some(look) => {
                look.world = match (&look.world, &fluid.world) {
                    (Some(file), Some(code)) => Some(horizon_mod_package::content::WorldFluid {
                        motion_scale: file.motion_scale,
                        can_push_entity: file.can_push_entity,
                        can_swim: file.can_swim,
                        can_drown: file.can_drown,
                        can_extinguish: file.can_extinguish,
                        fall_distance_modifier: file.fall_distance_modifier,
                        ..code.clone()
                    }),
                    (_, code) => code.clone(),
                };
                if fluid.bucket_item.is_some() {
                    look.bucket_item = fluid.bucket_item.clone();
                }
            }
            None => owner.content.fluids.push(fluid.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_values_opt_a_fluid_in_and_outlive_a_code_declaration() {
        use horizon_mod_package::content::WorldFluid;
        assert_eq!(entity_rules(&WorldFluid::default()), None);
        let file = WorldFluid {
            can_drown: Some(false),
            ..WorldFluid::default()
        };
        let rules = horizon_world::fluid::EntityFluidRules {
            can_drown: false,
            ..Default::default()
        };
        assert_eq!(entity_rules(&file), Some(rules));

        let look = |world| FluidLook {
            id: "oily:oil".into(),
            sprite: None,
            tint: None,
            bucket_item: None,
            light_level: 0,
            world: Some(world),
        };
        let mut content = Content::declared("oily");
        content.fluids.push(look(file));
        let mut mods = [ContentMod {
            id: "oily".into(),
            content,
            jars: Vec::new(),
        }];
        let code = WorldFluid {
            tick_delay: 20,
            ..WorldFluid::default()
        };
        accept_world_fluids(&mut mods, &[look(code)]);
        let world = mods[0].content.fluids[0].world.as_ref().unwrap();
        assert_eq!(world.tick_delay, 20);
        assert_eq!(entity_rules(world), Some(rules));
    }

    #[test]
    fn native_bucket_uses_the_file_id_only_when_generation_can_own_it() {
        let mut content = Content::declared("oily");
        let mut fluid = FluidLook {
            id: "oily:xp_still".into(),
            sprite: None,
            tint: None,
            bucket_item: Some("oily:xp_bucket".into()),
            light_level: 12,
            world: None,
        };
        content.fluids.push(fluid.clone());
        let mut mods = [ContentMod {
            id: "oily".into(),
            content,
            jars: Vec::new(),
        }];
        fluid.world = Some(Default::default());
        fluid.bucket_item = None;
        let bucket = native_world_bucket(&mods, &fluid).unwrap().unwrap();
        assert_eq!(bucket.id, "oily:xp_bucket");
        accept_world_fluids(&mut mods, std::slice::from_ref(&fluid));
        assert_eq!(mods[0].content.fluids[0].bucket_id(), Some(bucket.id));
        mods[0].content.fluids[0].bucket_item = Some("minecraft:stone".into());
        assert!(native_world_bucket(&mods, &fluid).is_err());
        fluid.world.as_mut().unwrap().bucket = false;
        assert!(native_world_bucket(&mods, &fluid).unwrap().is_none());
    }
}
