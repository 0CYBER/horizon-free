use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Alert,
    Quarantine,
    Enforce,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModCopies {
    #[default]
    Allow,
    Alert,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Track {
    #[default]
    Unstackable,
    Valuables,
    All,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    pub mode: Mode,
    pub mod_copies: ModCopies,
    pub track: Track,
    pub watched: Vec<String>,
    pub instance: u16,
    pub alerts: bool,
    pub alert_level: u8,
    pub log: String,
    pub flush_ms: u64,
    pub checkpoint_mb: u64,
    pub history_mb: u64,
    pub history_days: u64,
    pub velocity: VelocityConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: Mode::Alert,
            mod_copies: ModCopies::Allow,
            track: Track::Unstackable,
            watched: [
                "minecraft:diamond",
                "minecraft:diamond_ore",
                "minecraft:deepslate_diamond_ore",
                "minecraft:diamond_block",
                "minecraft:ancient_debris",
                "minecraft:netherite_scrap",
                "minecraft:netherite_ingot",
                "minecraft:netherite_block",
                "minecraft:emerald_block",
                "minecraft:beacon",
                "minecraft:nether_star",
                "minecraft:enchanted_golden_apple",
                "minecraft:shulker_shell",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            instance: 0,
            alerts: true,
            alert_level: 2,
            log: "logs/antidupe.log".into(),
            flush_ms: 1000,
            checkpoint_mb: 16,
            history_mb: 512,
            history_days: 30,
            velocity: VelocityConfig::default(),
        }
    }
}

impl Config {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn check(&self) -> Result<(), String> {
        if self.mode == Mode::Enforce {
            return Err(
                "antidupe.mode = \"enforce\" is unavailable in Phase 1; use \"alert\"".into(),
            );
        }
        if self.instance >= 4096 {
            return Err("antidupe.instance must be from 0 to 4095".into());
        }
        // No operator's level is above 4 (the console included), so a higher
        // `alert_level` would register `/antidupe` and the in-game alerts for
        // nobody: refuse it instead of starting silently unreachable.
        if self.alert_level > 4 {
            return Err("antidupe.alert_level is a permission level from 0 to 4 \
                 (use alerts = false to keep alerts out of chat)"
                .into());
        }
        if self.flush_ms == 0 {
            return Err("antidupe.flush_ms must be above zero".into());
        }
        if self.velocity.window_s < 10 {
            return Err("antidupe.velocity.window_s must be at least 10".into());
        }
        if self.velocity.max_windows == 0 {
            return Err("antidupe.velocity.max_windows must be above zero".into());
        }
        if Path::new(&self.log).has_root()
            || self.log.contains(':')
            || self.log.split(['/', '\\']).any(|part| part == "..")
        {
            return Err("antidupe.log must be a relative path inside the server folder".into());
        }
        Ok(())
    }
}

pub fn parse_section(server_toml: &str) -> Result<Config, String> {
    #[derive(Deserialize)]
    struct Server {
        #[serde(default)]
        antidupe: Config,
    }

    let server: Server = toml::from_str(server_toml).map_err(|err| err.to_string())?;
    server.antidupe.check()?;
    Ok(server.antidupe)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VelocityConfig {
    pub enabled: bool,
    pub window_s: u64,
    pub max_windows: usize,
    pub rule: Vec<VelocityRule>,
}

impl Default for VelocityConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            window_s: 600,
            max_windows: 16_384,
            rule: vec![
                VelocityRule {
                    items: [
                        "diamond",
                        "diamond_ore",
                        "deepslate_diamond_ore",
                        "ancient_debris",
                    ]
                    .map(|item| format!("minecraft:{item}"))
                    .into(),
                    per: VelocityScope::Player,
                    max: 256,
                    sources: vec![
                        MintSourceConfig::BlockBreak,
                        MintSourceConfig::MobDrop,
                        MintSourceConfig::LootChest,
                    ],
                },
                VelocityRule {
                    items: ["rail", "powered_rail", "detector_rail", "activator_rail"]
                        .map(|item| format!("minecraft:{item}"))
                        .into(),
                    per: VelocityScope::Chunk,
                    max: 512,
                    sources: vec![MintSourceConfig::BlockBreak],
                },
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VelocityRule {
    pub items: Vec<String>,
    pub per: VelocityScope,
    pub max: u32,
    #[serde(default)]
    pub sources: Vec<MintSourceConfig>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VelocityScope {
    Player,
    Chunk,
}

macro_rules! mint_sources {
    ($($source:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum MintSourceConfig { $($source),+, Menu }

        impl MintSourceConfig {
            pub(crate) fn matches(self, source: horizon_core::provenance::MintSource) -> bool {
                use horizon_core::provenance::MintSource;
                match self {
                    $(Self::$source => matches!(source, MintSource::$source),)+
                    Self::Menu => matches!(source, MintSource::Menu(_)),
                }
            }
        }
    };
}

mint_sources!(
    Unattributed,
    Adopted,
    Creative,
    Command,
    BlockBreak,
    Craft,
    Smelt,
    MobDrop,
    LootChest,
    Trade,
    Fishing,
    Copy,
    Mod,
);
