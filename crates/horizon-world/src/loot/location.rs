//! Location, block, entity and item predicate evaluation.
use super::*;

/// Whether a codec's id names `full`: identical strings match, and a bare path
/// or an empty namespace is `minecraft:`'s.
pub(super) fn same_id(id: &str, full: &str) -> bool {
    id == full || crate::datafix::dynamic::namespaced_eq(id, full)
}

/// `MinMaxBounds.Doubles.matches`: a bare number is an exact bound.
pub(super) fn bounds_f(v: &Value, x: f64) -> bool {
    match v {
        Value::Null => true,
        Value::Number(n) => n.as_f64() == Some(x),
        Value::Object(o) => {
            o.get("min")
                .and_then(Value::as_f64)
                .is_none_or(|min| x >= min)
                && o.get("max")
                    .and_then(Value::as_f64)
                    .is_none_or(|max| x <= max)
        }
        _ => false,
    }
}

/// `StatePropertiesPredicate.RangedMatcher`, whose bounds are strings; an
/// integer property compares numerically, any other by its string value.
pub(super) fn property_bounds(bounds: &serde_json::Map<String, Value>, have: &str) -> bool {
    let bound = |key: &str| {
        bounds.get(key).and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    };
    let min_ok =
        bound("min").is_none_or(|min| compare_property(have, &min) != std::cmp::Ordering::Less);
    let max_ok =
        bound("max").is_none_or(|max| compare_property(have, &max) != std::cmp::Ordering::Greater);
    min_ok && max_ok
}

pub(super) fn compare_property(have: &str, bound: &str) -> std::cmp::Ordering {
    match (have.parse::<i64>(), bound.parse::<i64>()) {
        (Ok(a), Ok(b)) => a.cmp(&b),
        _ => have.cmp(bound),
    }
}

/// `LocationCheck.test` / `LocationPredicate.matches` against a captured
/// [`LootPlace`]: the predicate at `ORIGIN + offset`. A field whose data the
/// roll did not capture fails; it is never taken as unconstrained.
/// `holder_set` resolves a published HolderSet (`#tag`, an id or a list of
/// ids) for the registries a location check names. A roll with neither an
/// origin nor a biome has nothing to test: no match.
pub fn evaluate_location_check(
    c: &Value,
    place: Option<&LootPlace>,
    biome: Option<&str>,
    holder_set: &dyn Fn(&str, &Value) -> Vec<String>,
) -> bool {
    let origin = place.and_then(|p| p.origin);
    // An explicit biome (the fishing roll names one without a place) wins
    // over the place's, which is captured at the origin.
    let biome = biome.or_else(|| place.and_then(|p| p.biome.as_deref()));
    // `LocationCheck.test`: no ORIGIN, no match. The main engine's
    // fishing roll names its biome without a place, so a biome-only
    // predicate keeps matching there.
    if origin.is_none() && biome.is_none() {
        return false;
    }
    let predicate = &c["predicate"];
    if predicate.is_null() {
        return true;
    }
    let Some(predicate) = predicate.as_object() else {
        return false;
    };
    let offset = [
        c["offsetX"].as_i64().unwrap_or(0),
        c["offsetY"].as_i64().unwrap_or(0),
        c["offsetZ"].as_i64().unwrap_or(0),
    ];
    let at = origin.map(|p| {
        [
            p[0] + offset[0] as f64,
            p[1] + offset[1] as f64,
            p[2] + offset[2] as f64,
        ]
    });
    if let Some(position) = predicate.get("position").filter(|p| !p.is_null()) {
        let Some(at) = at else { return false };
        // `LocationPredicate.PositionPredicate.matches`.
        if !bounds_f(&position["x"], at[0])
            || !bounds_f(&position["y"], at[1])
            || !bounds_f(&position["z"], at[2])
        {
            return false;
        }
    }
    if let Some(dimension) = predicate.get("dimension").filter(|d| !d.is_null()) {
        let Some(level) = place.and_then(|p| p.level.as_ref()) else {
            return false;
        };
        let Some(dimension) = dimension.as_str() else {
            return false;
        };
        if !same_id(dimension, &level.dimension) {
            return false;
        }
    }
    if let Some(biomes) = predicate.get("biomes").filter(|b| !b.is_null()) {
        // `LocationPredicate.biomes` reads `Level.getBiome` at the checked
        // position; the roll captured the biome at the origin only, so a
        // nonzero offset has no biome to compare and fails instead of
        // reusing the origin's.
        if offset != [0, 0, 0] {
            return false;
        }
        let Some(biome) = biome else {
            return false;
        };
        // `LocationPredicate.biomes`: a HolderSet, so a `#tag` (the loot
        // data's biome tags, packs included), an id or a list of ids.
        if !holder_set("worldgen/biome", biomes)
            .iter()
            .any(|b| b == biome)
        {
            return false;
        }
    }
    // Every remaining field is a fact of the block at the origin; the
    // place carries no world to read at an offset from it.
    let origin_only = place.filter(|_| offset == [0, 0, 0]);
    if let Some(block) = predicate.get("block").filter(|b| !b.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        if !block_predicate_matches(block, place, holder_set) {
            return false;
        }
    }
    if let Some(light) = predicate.get("light").filter(|l| !l.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(light_at) = place.light else {
            return false;
        };
        if !int_bounds(&light["light"], light_at) {
            return false;
        }
    }
    if let Some(fluid) = predicate.get("fluid").filter(|f| !f.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        // No fluid was captured at the origin: the predicate cannot be
        // answered, and must not match as the empty fluid. A read is
        // recorded by `fluid_captured`, by a recorded fluid, or both.
        if !place.fluid_captured && place.fluid.is_none() {
            return false;
        }
        // A FluidState's properties are not captured, so a `state`
        // matcher cannot be answered.
        if !fluid["state"].is_null() {
            return false;
        }
        // `FluidPredicate.matches` fails where the level is not loaded:
        // an uncaptured fluid is not the empty fluid, and only a captured
        // empty (`minecraft:empty` read at this block, recorded as such
        // or as no fluid with `fluid_captured`) matches an empty fluids
        // set.
        let have = place.fluid.as_deref().unwrap_or("minecraft:empty");
        let fluids = &fluid["fluids"];
        if !fluids.is_null() && !holder_set("fluid", fluids).iter().any(|f| f == have) {
            return false;
        }
    }
    if let Some(want) = predicate.get("can_see_sky").filter(|s| !s.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(want) = want.as_bool() else {
            return false;
        };
        if place.can_see_sky != Some(want) {
            return false;
        }
    }
    // `CampfireBlock.isSmokeyPos`: the place captured the answer at the
    // origin's block (a lit campfire up to five blocks below, unless a
    // block whose collision crosses the smoke's post comes first).
    if let Some(want) = predicate.get("smokey").filter(|s| !s.is_null()) {
        let Some(place) = origin_only else {
            return false;
        };
        let Some(want) = want.as_bool() else {
            return false;
        };
        if place.smokey != Some(want) {
            return false;
        }
    }
    if let Some(structures) = predicate.get("structures").filter(|s| !s.is_null()) {
        // `LocationPredicate.structures`: `getStructureWithPieceAt` finds
        // a start of a named structure with a piece at the position.
        let Some(place) = origin_only else {
            return false;
        };
        let Some(here) = place.structures.as_ref() else {
            return false;
        };
        let wanted = holder_set("worldgen/structure", structures);
        if !here
            .iter()
            .any(|s| s.piece && wanted.iter().any(|w| same_id(w, &s.name)))
        {
            return false;
        }
    }
    true
}

/// `BlockPredicate.matchesState` and `matchesBlockEntity` for the block
/// [`LootPlace::block`] captured. `holder_set` resolves the `blocks`
/// HolderSet.
pub fn block_predicate_matches(
    predicate: &Value,
    place: &LootPlace,
    holder_set: &dyn Fn(&str, &Value) -> Vec<String>,
) -> bool {
    let Some(state) = place.block.as_ref() else {
        return false;
    };
    let blocks = &predicate["blocks"];
    if !blocks.is_null() && !holder_set("block", blocks).iter().any(|b| b == &state.name) {
        return false;
    }
    for key in ["state", "properties"] {
        let Some(properties) = predicate.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (name, want) in properties {
            let Some(have) = state.properties.get(name) else {
                return false;
            };
            let holds = match want {
                Value::String(value) => have == value,
                Value::Bool(value) => have == &value.to_string(),
                Value::Number(value) => have == &value.to_string(),
                Value::Object(bounds) => property_bounds(bounds, have),
                _ => false,
            };
            if !holds {
                return false;
            }
        }
    }
    if let Some(nbt) = predicate.get("nbt").and_then(Value::as_str) {
        let Ok((pattern, _)) = horizon_core::nbt::parse_snbt(nbt) else {
            return false;
        };
        if !horizon_core::nbt::compare_nbt(&pattern, place.block_entity.as_ref()) {
            return false;
        }
    }
    // `DataComponentMatchers.components`: each listed component must
    // equal the block entity's collected value exactly, as the item
    // side compares it. A place captured without one fails.
    if let Some(matchers) = predicate
        .get("components")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
    {
        let Some(have) = place.block_entity_components.as_ref() else {
            return false;
        };
        for (id, want) in matchers {
            let want = match want {
                // `CustomData.CODEC` reads a compound; a data pack may
                // write it as JSON or as SNBT, as `NbtPredicate` does.
                Value::String(_) if id == "minecraft:custom_data" => nbt_predicate_tag(want),
                _ => json_tag(want),
            };
            // A conversion that fails matches nothing, not an absent component.
            let Some(want) = want else {
                return false;
            };
            let Some(have) = have.get(id.as_str()) else {
                return false;
            };
            if have != &want {
                return false;
            }
        }
    }
    // A custom predicate needs the predicate registry, which the place
    // does not carry; only an empty map holds.
    !predicate
        .get("predicates")
        .and_then(Value::as_object)
        .is_some_and(|p| !p.is_empty())
}

impl LootData {
    /// `EntityPredicate.matches`: the existing pure matcher shared by loot contexts.
    pub fn entity_matches(&self, p: &Value, e: Option<&LootEntity>) -> bool {
        let place = current_native_loot_place();
        self.entity_matches_at(p, e, place.as_deref())
    }

    /// `EntityPredicate.matches(level, position, entity)` as
    /// `LootItemEntityPropertyCondition.test` calls it: `place` is the
    /// roll's captured place (its level and ORIGIN). A sub-predicate whose
    /// facts the place or the entity capture does not hold fails, as
    /// vanilla's fail without a level or an origin; it is never taken as
    /// unconstrained.
    pub fn entity_matches_at(
        &self,
        p: &Value,
        e: Option<&LootEntity>,
        place: Option<&LootPlace>,
    ) -> bool {
        let Some(e) = e else { return false };
        let Some(parts) = p.as_object() else {
            return true;
        };
        let data = self;
        parts.iter().all(|(key, v)| match key.as_str() {
            "minecraft:entity_type" => data.holder_set("entity_type", v).contains(&e.kind),
            "minecraft:flags" => v.as_object().into_iter().flatten().all(|(flag, want)| {
                let want = want.as_bool().unwrap_or(false);
                match flag.as_str() {
                    "is_on_fire" => e.on_fire == want,
                    // EntityFlagsPredicate: only living entities have an age.
                    "is_baby" => !e.living || e.baby == want,
                    "is_fall_flying" => !e.living || !want,
                    _ => !want,
                }
            }),
            "minecraft:equipment" => {
                e.living
                    && v.as_object().into_iter().flatten().all(|(slot, item)| {
                        e.item(slot)
                            .is_some_and(|stack| self.item_matches(item, stack))
                    })
            }
            // SlotsPredicate (EntitySlotsPredicate): every range must have an
            // item matching its predicate.
            "minecraft:slots" => v.as_object().into_iter().flatten().all(|(range, item)| {
                slot_range_equipment(range).iter().any(|slot| {
                    e.item(slot)
                        .is_some_and(|stack| self.item_matches(item, stack))
                })
            }),
            "minecraft:components" => v.as_object().into_iter().flatten().all(|(c, want)| match c
                .as_str()
            {
                "minecraft:sheep/color" => e
                    .sheep
                    .as_ref()
                    .is_some_and(|(color, _)| want.as_str() == Some(color)),
                "minecraft:frog/variant" => {
                    e.frog_variant.is_some() && want.as_str() == e.frog_variant.as_deref()
                }
                "minecraft:chicken/variant" => {
                    e.chicken_variant.is_some() && want.as_str() == e.chicken_variant.as_deref()
                }
                _ => false,
            }),
            "minecraft:type_specific/sheep" => e
                .sheep
                .as_ref()
                .is_some_and(|(_, sheared)| v["sheared"].as_bool().is_none_or(|w| w == *sheared)),
            "minecraft:type_specific/cube_mob" => {
                e.cube_size.is_some_and(|size| int_bounds(&v["size"], size))
            }
            // RaiderPredicate.matches: both fields default to false.
            "minecraft:type_specific/raider" => e.captain.is_some_and(|captain| {
                e.has_raid == v["has_raid"].as_bool().unwrap_or(false)
                    && captain == v["is_captain"].as_bool().unwrap_or(false)
            }),
            // DistanceToPlayerPredicate.matches: ORIGIN against the entity,
            // false without an origin (`position == null` in vanilla).
            "minecraft:distance" => match (place.and_then(|p| p.origin), e.position) {
                (Some(from), Some(at)) => {
                    let d = [from[0] - at[0], from[1] - at[1], from[2] - at[2]];
                    bounds_f(&v["x"], d[0].abs())
                        && bounds_f(&v["y"], d[1].abs())
                        && bounds_f(&v["z"], d[2].abs())
                        && bounds_f(&v["horizontal"], (d[0] * d[0] + d[2] * d[2]).sqrt())
                        && bounds_f(
                            &v["absolute"],
                            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
                        )
                }
                _ => false,
            },
            // EntityLocationPredicate.matches: the location predicate at
            // the entity, on the roll's level. The place captured its
            // block facts at ORIGIN, so they stand for the entity's block
            // only in the entity's own block; elsewhere they are dropped
            // and a predicate naming them fails instead of reading the
            // origin's. Position and dimension read the entity and the
            // level either way.
            "minecraft:location" => match e.position {
                Some(at) => {
                    let mut here = place.cloned().unwrap_or_default();
                    let same_block = here
                        .origin
                        .is_some_and(|o| o.map(|c| c.floor()) == at.map(|c| c.floor()));
                    here.origin = Some(at);
                    if !same_block {
                        here.biome = None;
                        here.block = None;
                        here.light = None;
                        here.can_see_sky = None;
                        here.fluid = None;
                        here.fluid_captured = false;
                        here.smokey = None;
                        here.structures = None;
                    }
                    let condition = serde_json::json!({"predicate": v});
                    evaluate_location_check(&condition, Some(&here), None, &|registry, value| {
                        data.holder_set(registry, value)
                    })
                }
                None => false,
            },
            // PlayerPredicate.matches: a ServerPlayer first. The loot
            // capture holds none of its level, food, gamemode, stats,
            // recipes, advancements, looking-at or input facts, so a
            // predicate naming any of those fails closed, as the whole
            // arm did before; an empty one is the is-a-player test.
            "minecraft:type_specific/player" => {
                e.kind == "minecraft:player" && v.as_object().is_some_and(|o| o.is_empty())
            }
            // `EntityPartialComponentsPredicate.matches`: every listed
            // component predicate must hold against what `Entity.get`
            // supplies — `CUSTOM_NAME`, `CUSTOM_DATA`, and
            // `VILLAGER_VARIANT` on villagers. The rest name item
            // components, which `Entity.get` answers null for, so they
            // fail; an unprojected capture fails closed the same way.
            "minecraft:predicates" => v.as_object().into_iter().flatten().all(|(c, want)| {
                match c.as_str() {
                    // No registered predicate type: `Type.CODEC` resolves
                    // `custom_name` through its data-component-type arm to
                    // an `AnyValueType` on `CUSTOM_NAME`, whose codec is
                    // `MapCodec.unitCodec` — any map parses (contents
                    // dropped), a non-map is a parse error — and
                    // `AnyValue.matches` is presence only. So any map
                    // matches a named entity; a non-map never does.
                    "minecraft:custom_name" => {
                        want.as_object().is_some() && e.custom_name.is_some()
                    }
                    "minecraft:custom_data" => {
                        let data = match &e.custom_data {
                            Some(Tag::Compound(c)) => Some(c),
                            _ => None,
                        };
                        e.custom_data.is_some() && custom_data_matches(want, data)
                    }
                    "minecraft:villager/variant" => {
                        e.villager_variant.as_ref().is_some_and(|variant| {
                            // A bare id names the `minecraft` namespace.
                            data.holder_set("villager_type", want).iter().any(|id| {
                                if id.contains(':') {
                                    id == variant
                                } else {
                                    format!("minecraft:{id}") == *variant
                                }
                            })
                        })
                    }
                    _ => false,
                }
            }),
            "minecraft:vehicle" => self.entity_matches_at(v, e.vehicle.as_deref(), place),
            // `MobEffectsPredicate.matches`: a living entity with every listed
            // effect, each within its bounds.
            "minecraft:effects" => {
                e.living
                    && v.as_object().into_iter().flatten().all(|(id, want)| {
                        let flag = |key: &str, have: bool| {
                            want[key].as_bool().is_none_or(|wanted| wanted == have)
                        };
                        e.effects.iter().any(|effect| {
                            same_id(id, &effect.id)
                                && int_bounds(&want["amplifier"], effect.amplifier)
                                && int_bounds(&want["duration"], effect.duration)
                                && flag("ambient", effect.ambient)
                                && flag("visible", effect.visible)
                        })
                    })
            }
            // `NbtPredicate.matches`: a subset of the entity's saved data.
            "minecraft:nbt" => match &e.nbt {
                Some(Tag::Compound(saved)) => custom_data_matches(v, Some(saved)),
                _ => false,
            },
            _ => false,
        })
    }
    /// `ItemPredicate.test`.
    pub fn item_matches(&self, p: &Value, stack: &LootStack) -> bool {
        p.is_null()
            || (p["items"].is_null() || self.item_in(stack.item(), &p["items"]))
                && json_tag(p).is_some_and(|p| matches_stack(self, &p, stack, 0))
    }
}
