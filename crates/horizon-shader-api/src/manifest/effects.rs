//! Frame and stage settings that depend on the pack's declared options.
use super::{
    DISPLACEMENT_CELLS, DISPLACEMENT_DISTANCES, Displacement, Jitter, MOON_PERIODS, OptionKind,
    PackOption, REFLECTION_SCALES, RawDisplacement, Reflection, SHADOW_DISTANCES,
    SHADOW_RESOLUTIONS, SUN_PATH_ROTATIONS, Shadow, SkyClouds, Stage,
};

fn option<'a>(options: &'a [PackOption], key: &str, id: &str) -> Result<&'a OptionKind, String> {
    options
        .iter()
        .find(|o| o.id == id)
        .map(|o| &o.kind)
        .ok_or_else(|| format!("{key}: `{id}` is no option"))
}

fn check_bool(options: &[PackOption], key: &str, id: Option<&str>) -> Result<(), String> {
    if let Some(id) = id
        && !options
            .iter()
            .any(|o| o.id == id && matches!(o.kind, OptionKind::Bool { .. }))
    {
        return Err(format!("{key}: `{id}` is no bool option"));
    }
    Ok(())
}

/// Whether `id` is an `int` option or a `choice` whose every value stands for a number
/// (`OptionKind::number`) that `valid` takes.
fn numbers_in(options: &[PackOption], id: &str, valid: impl Fn(f64) -> bool) -> bool {
    options.iter().any(|o| {
        o.id == id
            && match &o.kind {
                OptionKind::Int { min, max, .. } => {
                    valid(f64::from(*min)) && valid(f64::from(*max))
                }
                OptionKind::Choice { values, .. } => {
                    (0..values.len()).all(|i| o.kind.number(i as f64).is_some_and(&valid))
                }
                OptionKind::Float { .. } | OptionKind::Bool { .. } => false,
            }
    })
}

pub(super) fn check_jitter(jitter: &Jitter, options: &[PackOption]) -> Result<(), String> {
    if let Jitter::While(id) = jitter {
        option(options, "frame.jitter", id)?;
    }
    Ok(())
}

pub(super) fn check_reflection(
    r: &Reflection,
    has_material: bool,
    options: &[PackOption],
) -> Result<(), String> {
    if !has_material {
        return Err("[reflection] needs [material]".into());
    }
    if let Some(id) = &r.option {
        option(options, "reflection.option", id)?;
    }
    if let Some(scale) = r.scale
        && !REFLECTION_SCALES.contains(&scale)
    {
        return Err(format!(
            "[reflection] scale {scale} is not one of {REFLECTION_SCALES:?}"
        ));
    }
    if let Some(id) = &r.scale_option {
        let scale_ok = |v: f64| REFLECTION_SCALES.iter().any(|&s| v == f64::from(s));
        let valid = options.iter().any(|o| {
            o.id == *id
                && match &o.kind {
                    OptionKind::Bool { .. } => true,
                    OptionKind::Choice { values, .. } => {
                        (0..values.len()).all(|i| o.kind.number(i as f64).is_some_and(scale_ok))
                    }
                    OptionKind::Float { .. } | OptionKind::Int { .. } => false,
                }
        });
        if !valid {
            return Err(format!(
                "reflection.scale_option: `{id}` is no bool or choice of scales in \
                 {REFLECTION_SCALES:?}"
            ));
        }
    }
    Ok(())
}

pub(super) fn check_shadow(s: &Shadow, options: &[PackOption]) -> Result<(), String> {
    if !SHADOW_RESOLUTIONS.contains(&s.resolution) {
        return Err(format!(
            "shadow.resolution {} is not in {SHADOW_RESOLUTIONS:?}",
            s.resolution
        ));
    }
    if !SHADOW_DISTANCES.contains(&s.distance) {
        return Err(format!(
            "shadow.distance {} is not in {SHADOW_DISTANCES:?}",
            s.distance
        ));
    }
    if let Some(id) = &s.option {
        option(options, "shadow.option", id)?;
    }
    check_bool(
        options,
        "shadow.entities_option",
        s.entities_option.as_deref(),
    )?;
    let resolution = |v: f64| v.fract() == 0.0 && SHADOW_RESOLUTIONS.contains(&(v as u32));
    if let Some(id) = &s.resolution_option
        && !numbers_in(options, id, resolution)
    {
        return Err(format!(
            "shadow.resolution_option: `{id}` is no int or choice of resolutions in \
             {SHADOW_RESOLUTIONS:?}"
        ));
    }
    let distance = |v: f64| SHADOW_DISTANCES.contains(&(v as f32));
    if let Some(id) = &s.distance_option
        && !numbers_in(options, id, distance)
    {
        return Err(format!(
            "shadow.distance_option: `{id}` is no int or choice of distances in \
             {SHADOW_DISTANCES:?}"
        ));
    }
    Ok(())
}

fn check_clouds(clouds: &SkyClouds, options: &[PackOption]) -> Result<(), String> {
    let Some(id) = clouds.option_id() else {
        return Ok(());
    };
    let kind = option(options, "sky.clouds", id)?;
    let SkyClouds::Values { values, .. } = clouds else {
        return Ok(());
    };
    if values.is_empty() {
        return Err("sky.clouds.values: can't be empty".into());
    }
    match kind {
        OptionKind::Choice {
            values: choices, ..
        } => {
            if let Some(v) = values
                .iter()
                .copied()
                .find(|v| !usize::try_from(*v).is_ok_and(|i| i < choices.len()))
            {
                return Err(format!(
                    "sky.clouds.values: {v} is not an index of choice `{id}` \
                     (0..{})",
                    choices.len()
                ));
            }
        }
        OptionKind::Int { min, max, .. } => {
            if let Some(v) = values.iter().copied().find(|v| !(*min..=*max).contains(v)) {
                return Err(format!(
                    "sky.clouds.values: {v} is not in {min}..={max} for int \
                     `{id}`"
                ));
            }
        }
        OptionKind::Bool { .. } | OptionKind::Float { .. } => {
            return Err(format!(
                "sky.clouds.values: `{id}` is no int or choice option"
            ));
        }
    }
    Ok(())
}

pub(super) fn check_sky(sky: &Stage, options: &[PackOption]) -> Result<(), String> {
    if let Some(clouds) = &sky.clouds {
        check_clouds(clouds, options)?;
    }
    let tilt = |v: f64| SUN_PATH_ROTATIONS.contains(&(v as f32));
    if let Some(id) = &sky.sun_path_rotation_option
        && !numbers_in(options, id, tilt)
    {
        return Err(format!(
            "sky.sun_path_rotation_option: `{id}` is no int or choice of tilts in {}..={}",
            SUN_PATH_ROTATIONS.start(),
            SUN_PATH_ROTATIONS.end()
        ));
    }
    if let Some(days) = sky.moon_period
        && !MOON_PERIODS.contains(&days)
    {
        return Err(format!(
            "[sky] moon_period {days} is not in {MOON_PERIODS:?}"
        ));
    }
    if let Some(id) = &sky.moon_period_option {
        if sky.moon_period.is_none() {
            return Err("[sky] moon_period_option needs moon_period".into());
        }
        option(options, "sky.moon_period_option", id)?;
    }
    Ok(())
}

pub(super) fn check_displacement(
    d: RawDisplacement,
    has_material: bool,
    options: &[PackOption],
) -> Result<Displacement, String> {
    if !has_material {
        return Err("[displacement] needs [material]".into());
    }
    if !DISPLACEMENT_DISTANCES.contains(&d.distance) {
        return Err(format!(
            "displacement.distance {} is not in {DISPLACEMENT_DISTANCES:?}",
            d.distance
        ));
    }
    if !DISPLACEMENT_CELLS.contains(&d.cells) {
        return Err(format!(
            "displacement.cells {} is not in {DISPLACEMENT_CELLS:?}",
            d.cells
        ));
    }
    check_bool(options, "displacement.option", d.option.as_deref())?;
    check_bool(
        options,
        "displacement.steps_option",
        d.steps_option.as_deref(),
    )?;
    if let Some(id) = &d.cells_option
        && !options.iter().any(|o| {
            o.id == *id
                && matches!(&o.kind, OptionKind::Choice { values, .. } if values
                    .iter()
                    .all(|v| v.parse().is_ok_and(|c| DISPLACEMENT_CELLS.contains(&c))))
        })
    {
        return Err(format!(
            "displacement.cells_option: `{id}` is no choice of cell counts in \
             {DISPLACEMENT_CELLS:?}"
        ));
    }
    Ok(Displacement {
        distance: d.distance,
        cells: d.cells,
        option: d.option,
        cells_option: d.cells_option,
        steps_option: d.steps_option,
    })
}
