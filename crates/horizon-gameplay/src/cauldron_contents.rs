//! Validation of a fluid capability against the registered block state range.
use horizon_world::registry::BlockRegistry;

/// Resolve the optional level property and reject content whose capacity cannot
/// be represented or divided evenly across the block's integer levels.
pub fn resolve_levels(
    registry: &BlockRegistry,
    block: &str,
    fluid: &str,
    total: u32,
    level: Option<&str>,
) -> Result<Option<(String, u32)>, String> {
    let level = match level {
        None => None,
        Some(property) => {
            let values = registry.property_values(block, property);
            if values.is_empty() {
                return Err(format!(
                    "{block} has no property {property} to hold {fluid}'s level"
                ));
            }
            let mut integers = values
                .iter()
                .map(|value| {
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|n| n.to_string() == *value)
                        .ok_or(())
                })
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| format!("{block}'s property {property} isn't an integer property"))?;
            integers.sort_unstable();
            let levels = *integers.last().unwrap();
            let first = integers[0];
            if levels == 0
                || first > 1
                || integers
                    .windows(2)
                    .any(|pair| pair[0].checked_add(1) != Some(pair[1]))
            {
                return Err(format!(
                    "{block}'s property {property} must contain every integer level from 1"
                ));
            }
            Some((property.to_owned(), levels))
        }
    };
    let levels = level.as_ref().map_or(1, |&(_, levels)| levels);
    if total > i32::MAX as u32 {
        return Err(format!(
            "{block} holds more {fluid} than the fluid capability can represent"
        ));
    }
    if total == 0 {
        return Err(format!("{block} would hold 0 mB of {fluid}"));
    }
    if !total.is_multiple_of(levels) {
        return Err(format!(
            "{block} would hold {total} mB of {fluid}, which doesn't divide evenly by its \
             {levels} levels"
        ));
    }
    Ok(level)
}
