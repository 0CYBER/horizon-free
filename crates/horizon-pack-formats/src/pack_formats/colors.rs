//! Polytone's custom colours (`horizon_polytone::colors`, `colors.json` or `color.properties`)
//! as the engine's pack colours ([`horizon_client_render::pack_palette::PackColors`]).
use horizon_client_render::resource_source::ResourceSource;

use horizon_polytone::colors::PackColors;

use horizon_client_render::block_entity_render::DYES;
use horizon_client_render::pack_palette::{self, Environment};

fn fluid(fog: horizon_polytone::colors::FluidFog) -> pack_palette::FluidFog {
    pack_palette::FluidFog {
        color: fog.color,
        radius: fog.radius,
        fade: fog.fade,
    }
}

/// The largest colour or fluid modifier file read, and the most read from all of them: a
/// server's pack chooses their size.
const MAX_FILE: u64 = 1 << 20;
const MAX_TOTAL: u64 = 8 << 20;

/// The colours of every namespace's file under the pack overlay at `root`.
pub fn read(root: &ResourceSource) -> pack_palette::PackColors {
    let left = std::cell::Cell::new(MAX_TOTAL);
    let text = |path: &str| {
        let max = MAX_FILE.min(left.get());
        if max == 0 {
            return None;
        }
        match root.read_limited(path, max) {
            Ok(bytes) => {
                left.set(left.get() - bytes.len() as u64);
                String::from_utf8(bytes).ok()
            }
            Err(e) => {
                // A refused file was still read, up to one byte past its limit.
                if e.kind() != std::io::ErrorKind::NotFound {
                    left.set(left.get().saturating_sub(max + 1));
                    log::warn!("Polytone {path}: {e}");
                }
                None
            }
        }
    };
    let colors = PackColors::from_files(root.namespaces("assets").into_iter().map(|ns| {
        let base = format!("assets/{ns}/polytone");
        (
            text(&format!("{base}/color.properties")),
            text(&format!("{base}/colors.json")),
        )
    }));
    let fogs = horizon_polytone::colors::FluidFogs::from_files(
        root.list_under("assets", &["polytone/fluid_modifiers"])
            .into_iter()
            .filter(|p| p.ends_with(".json"))
            .filter_map(|p| text(&p).map(|text| (p, text))),
    );
    let by_dye = |f: &dyn Fn(&str) -> Option<u32>| std::array::from_fn(|i| f(DYES[i].0));
    let env = colors.env;
    pack_palette::PackColors {
        dye_diffuse: by_dye(&|name| colors.dye(name, "diffuse")),
        dye_text: by_dye(&|name| colors.dye(name, "text")),
        sheep: by_dye(&|name| colors.sheep(name)),
        redstone: std::array::from_fn(|i| colors.redstone(i as u8)),
        effects: colors.effects(),
        entity_shadows: colors.entity_shadows(),
        xp_bar: colors.xp_bar(),
        env: Environment {
            powder_snow_fog: env.powder_snow_fog,
            blindness_fog_distance: env.blindness_fog_distance,
            darkness_fog_distance: env.darkness_fog_distance,
            boss_fog_distance: env.boss_fog_distance,
            water_fog_brightening: env.water_fog_brightening,
            water_fog_brightening_time: env.water_fog_brightening_time,
            horizon_height: env.horizon_height,
        },
        fluid_fog: pack_palette::FluidFogs {
            water: fogs.water.map(fluid),
            lava: fogs.lava.map(fluid),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client_render::pack_palette::{diffuse, redstone, sheep_wool, text};

    #[test]
    fn an_oversized_colour_file_is_left_out() {
        let dir = std::env::temp_dir().join(format!("pack-big-colors-{}", std::process::id()));
        let file = |ns: &str, name: &str, key: &str, size: u64| {
            let path = dir.join(format!("assets/{ns}/polytone/{name}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = format!(r#"{{"effect": {{"{key}": "00ff00"}}}}"#);
            let padding = " ".repeat(size as usize - text.len());
            std::fs::write(path, text + &padding).unwrap();
        };
        file("big", "colors.json", "speed", MAX_FILE + 1);
        file("fits", "colors.json", "haste", MAX_FILE);
        let colors = read(&ResourceSource::directory(dir.clone()));
        assert_eq!(colors.effects, [("haste".to_owned(), 0x00ff00)]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_colour_files_of_all_namespaces_share_one_budget() {
        let dir = std::env::temp_dir().join(format!("pack-many-colors-{}", std::process::id()));
        let count = MAX_TOTAL / MAX_FILE + 1;
        for i in 0..count {
            let path = dir.join(format!("assets/n{i:02}/polytone/colors.json"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = format!(r#"{{"effect": {{"e{i:02}": "00ff00"}}}}"#);
            let padding = " ".repeat(MAX_FILE as usize - text.len());
            std::fs::write(path, text + &padding).unwrap();
        }
        let colors = read(&ResourceSource::directory(dir.clone()));
        assert_eq!(colors.effects.len() as u64, count - 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refused_colour_files_use_the_budget_too() {
        let dir = std::env::temp_dir().join(format!("pack-refused-colors-{}", std::process::id()));
        let write = |ns: &str, text: String| {
            let path = dir.join(format!("assets/{ns}/polytone/colors.json"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for i in 0..MAX_TOTAL / MAX_FILE {
            write(&format!("n{i:02}"), " ".repeat(MAX_FILE as usize + 1));
        }
        write("z", r#"{"effect": {"speed": "00ff00"}}"#.to_owned());
        let colors = read(&ResourceSource::directory(dir.clone()));
        assert_eq!(colors.effects, []);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_pack_recolours_only_what_it_names() {
        // Dyes no other test draws: the table is process-wide.
        let dir = std::env::temp_dir().join(format!("pack-dyes-{}", std::process::id()));
        let polytone = dir.join("assets/obs/polytone");
        std::fs::create_dir_all(&polytone).unwrap();
        std::fs::write(
            polytone.join("colors.json"),
            r#"{"dye": {"cyan": {"diffuse": "00ff00", "text": "0000ff"}}, "sheep": {"pink": "2040ff"}, "redstone": {"7": "0x123456"}}"#,
        )
        .unwrap();
        let fluids = polytone.join("fluid_modifiers/nested");
        std::fs::create_dir_all(&fluids).unwrap();
        std::fs::write(
            fluids.join("water.json"),
            r#"{"targets":["minecraft:water"],"fog_colormap":"abcdef","fog_radius":0.3}"#,
        )
        .unwrap();
        let colors = read(&ResourceSource::directory(dir.clone()));
        let water = colors.fluid_fog.water.unwrap();
        assert_eq!(water.color, Some(0xabcdef));
        assert_eq!(water.radius, 0.3);
        assert_eq!(colors.fluid_fog.lava, None);
        horizon_client_render::pack_palette::set(&colors);
        let (cyan, pink, purple) = (9, 6, 10);
        assert_eq!(diffuse(cyan), 0x00ff00);
        assert_eq!(text(cyan), 0x0000ff);
        assert_eq!(sheep_wool(pink as u8), 0x2040ff);
        // Wool reads vanilla's dye, not the pack's diffuse: 75% of 0x169C9C.
        assert_eq!(sheep_wool(cyan as u8), 0x107575);
        assert_eq!(diffuse(purple), 0x8932B8);
        assert_eq!(text(purple), 0xA020F0);
        assert_eq!((redstone(7), redstone(15)), (Some(0x123456), None));
        horizon_client_render::pack_palette::set(&Default::default());
        assert_eq!(redstone(7), None);
        assert_eq!(diffuse(cyan), 0x169C9C);
        assert_eq!(sheep_wool(pink as u8), 0xB6687F);
        std::fs::remove_dir_all(&dir).ok();
    }
}
