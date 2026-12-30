//! Declarations that match sprites, blocks, entities, particles and biomes to shader inputs.
use super::{
    BiomeEntry, EntityMaterial, LightColor, MAX_BIOME_KEY, MAX_BIOMES, MAX_ENTITY_MATERIAL_ID,
    MAX_ENTITY_MATERIALS, MAX_LIGHTS, MAX_MATERIALS, MAX_PARTICLE_LIGHTS, MAX_TAGS, Material,
    ParticleLight, SpriteTag, pack_identifier, resource_name,
};

pub(super) fn check_tags(tags: &[SpriteTag], reads_tags: bool) -> Result<(), String> {
    // `RayHit` has a surface's tags and material id, as `MaterialInput` does.
    if !tags.is_empty() && !reads_tags {
        return Err("tags are read by the material stage and by `trace`: \
             give it a [material] or a [ray_tracing]"
            .into());
    }
    if tags.len() > MAX_TAGS {
        return Err(format!(
            "{} tags; a pack may declare {MAX_TAGS}",
            tags.len()
        ));
    }
    for (i, tag) in tags.iter().enumerate() {
        let id = &tag.id;
        if !pack_identifier(id) {
            return Err(format!("tag {id:?}: the id must be a WGSL identifier"));
        }
        if tags[..i].iter().any(|t| &t.id == id) {
            return Err(format!("tag {id:?} is declared twice"));
        }
        let sprite_ok = |p: &String| !p.is_empty() && p.matches('*').count() <= 1;
        if tag.sprites.is_empty() || !tag.sprites.iter().all(sprite_ok) {
            return Err(format!(
                "tag {id:?}: needs sprites, each a name with at most one *"
            ));
        }
    }
    Ok(())
}

pub(super) fn check_materials(
    materials: &[Material],
    reads_materials: bool,
    solid_ids: &[u32],
) -> Result<(), String> {
    if !materials.is_empty() && !reads_materials && solid_ids.is_empty() {
        return Err("materials are read by the material stage, `trace`, \
             shadow.solid_materials and `block_at`: give it a [material], a [ray_tracing] \
             or blocks = true, or use them there"
            .into());
    }
    if materials.len() > MAX_MATERIALS {
        return Err(format!(
            "{} materials; a pack may declare {MAX_MATERIALS}",
            materials.len()
        ));
    }
    for m in materials {
        if !(1..=65535).contains(&m.id) {
            return Err(format!("material id {} is not in 1..=65535", m.id));
        }
        let mut listed = m.sprites.iter().chain(&m.blocks);
        if m.sprites.is_empty() && m.blocks.is_empty() || listed.any(String::is_empty) {
            return Err(format!("material {}: needs sprites or blocks", m.id));
        }
        if let Some(tag) = m
            .blocks
            .iter()
            .find(|b| b.strip_prefix('#').is_some_and(|t| !resource_name(t)))
        {
            return Err(format!(
                "material {}: the tag {tag:?} is not `#name` or `#namespace:name`",
                m.id
            ));
        }
        if let Some(block) = m.blocks.iter().find(|b| b.contains(char::is_whitespace)) {
            return Err(format!(
                "material {}: the block {block:?} has a space in it",
                m.id
            ));
        }
    }
    for id in solid_ids {
        if !materials.iter().any(|m| m.id == *id) {
            return Err(format!(
                "shadow.solid_materials: no [[materials]] entry has id {id}"
            ));
        }
    }
    Ok(())
}

pub(super) fn check_lights(
    lights: &[LightColor],
    particle_lights: &[ParticleLight],
) -> Result<(), String> {
    if particle_lights.len() > MAX_PARTICLE_LIGHTS {
        return Err(format!(
            "{} [[particle_lights]]; a pack may declare {MAX_PARTICLE_LIGHTS}",
            particle_lights.len()
        ));
    }
    for l in particle_lights {
        if l.particles.is_empty() {
            return Err("a [[particle_lights]] entry needs particles".into());
        }
        if l.color.iter().any(|c| !(0.0..=1.0).contains(c)) {
            return Err(format!(
                "particle light color {:?} is not in 0..=1 per channel",
                l.color
            ));
        }
        if !(0.25..=16.0).contains(&l.reach) {
            return Err(format!(
                "particle light reach {} is not in 0.25..=16",
                l.reach
            ));
        }
    }
    if lights.len() > MAX_LIGHTS {
        return Err(format!(
            "{} [[lights]]; a pack may declare {MAX_LIGHTS}",
            lights.len()
        ));
    }
    if let Some(l) = lights
        .iter()
        .find(|l| l.color.iter().any(|c| !(0.0..=4.0).contains(c)))
    {
        return Err(format!(
            "light color {:?} is not in 0..=4 per channel",
            l.color
        ));
    }
    if lights
        .iter()
        .any(|l| l.blocks.is_empty() || l.blocks.iter().any(String::is_empty))
    {
        return Err("a [[lights]] entry needs blocks".into());
    }
    Ok(())
}

pub(super) fn check_entity_materials(materials: &[EntityMaterial]) -> Result<(), String> {
    if materials.len() > MAX_ENTITY_MATERIALS {
        return Err(format!(
            "{} [[entity_materials]]; a pack may declare {MAX_ENTITY_MATERIALS}",
            materials.len()
        ));
    }
    for m in materials {
        if !(1..=MAX_ENTITY_MATERIAL_ID).contains(&m.id) {
            return Err(format!(
                "[[entity_materials]] id {} is not in 1..={MAX_ENTITY_MATERIAL_ID}",
                m.id
            ));
        }
        let mut patterns = m.entities.iter().chain(&m.block_entities).chain(&m.items);
        if patterns.clone().next().is_none() || patterns.any(String::is_empty) {
            return Err(
                "an [[entity_materials]] entry needs entities, block_entities or items".into(),
            );
        }
    }
    Ok(())
}

pub(super) fn check_biomes(biomes: &[BiomeEntry]) -> Result<(), String> {
    if biomes.len() > MAX_BIOMES {
        return Err(format!(
            "{} [[biomes]]; a pack may declare {MAX_BIOMES}",
            biomes.len()
        ));
    }
    for b in biomes {
        if !(1..=MAX_BIOME_KEY).contains(&b.key) {
            return Err(format!(
                "[[biomes]] key {} is not in 1..={MAX_BIOME_KEY}",
                b.key
            ));
        }
        if b.biomes.is_empty() || b.biomes.iter().any(String::is_empty) {
            return Err("a [[biomes]] entry needs biomes".into());
        }
    }
    Ok(())
}
