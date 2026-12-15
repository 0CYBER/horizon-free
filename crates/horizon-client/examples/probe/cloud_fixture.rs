//! CloudRenderer face selection and mesh traversal, without a GPU.
use horizon_assets::resource_source::{Resource, ResourceSource};
use horizon_client::{
    clouds,
    environment::{Environment, Sample},
};
use std::{fmt::Write, fs};
pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = crate::args().collect();
    let mut output = String::new();
    let base = Environment::load_dimension(
        &ResourceSource::indexed(std::collections::BTreeMap::from([(
            "data/minecraft/dimension_type/overworld.json".into(),
            Resource::bytes(b"{}".to_vec()),
        )])),
        "overworld",
    )?;
    let texture = (1, 1, vec![true]);
    for (case, line) in fs::read_to_string(&args[1])?.lines().enumerate() {
        if let Some(layer) = line.strip_prefix("3 ") {
            let (height, camera_y) = layer.split_once(' ').unwrap();
            let data = serde_json::json!({
                "attributes": {"minecraft:visual/cloud_height": height.parse::<f32>()?}
            });
            let sky = Environment::with_type(&base, &data)
                .unwrap()
                .sample(&Sample::default());
            let input = clouds::Input {
                texture: &texture,
                uv: [0.5; 2],
                camera: glam::DVec3::new(0.0, camera_y.parse()?, 0.0),
                height: sky.cloud_height,
                time: 0,
                partial_tick: 0.0,
                range: 2,
                fast: false,
                color: sky.cloud_color,
            };
            let (bottom, top_face, bottom_face) = input.layer_state();
            writeln!(
                output,
                "{case} {:08x} {top_face} {bottom_face}",
                bottom.to_bits()
            )?;
            continue;
        }
        let values: Vec<i32> = line
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        let [kind, x, z, bottom, neighbors] = values.as_slice() else {
            panic!("invalid case")
        };
        write!(output, "{case}")?;
        let mut cell = |x, z, neighbors| {
            let empty = std::array::from_fn(|i| neighbors & (1 << i) != 0);
            for (direction, inside) in clouds::faces(clouds::face_mask(x, z, *bottom as f32, empty))
            {
                write!(output, " {x},{z},{direction},{}", u8::from(inside)).unwrap();
            }
        };
        let radius = if *kind == 2 {
            clouds::radius_cells(*x)
        } else {
            *x
        };
        if *kind == 0 {
            cell(*x, *z, *neighbors);
        } else {
            for (x, z) in clouds::cells(radius) {
                cell(x, z, 0);
            }
        }
        output.push('\n');
    }
    fs::write(&args[2], output)?;
    Ok(())
}
