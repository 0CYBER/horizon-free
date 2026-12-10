//! Opt-in observation of item identity and conservation on dedicated servers.

mod config;
mod ledger;
mod shards;
mod velocity;
mod wal;

pub use config::{
    Config, MintSourceConfig, ModCopies, Mode, Track, VelocityConfig, VelocityRule, VelocityScope,
    parse_section,
};
use horizon_core::provenance::{self, Loaded};
use std::{path::Path, sync::Arc};

pub fn install() {
    provenance::register_loader(load_from_server_toml);
}

pub fn load_from_server_toml(server_toml: &str, world_dir: &Path) -> Loaded {
    let config = match parse_section(server_toml) {
        Ok(config) if config.enabled => config,
        Ok(_) => return Loaded::Disabled,
        Err(err) => return Loaded::Error(err),
    };
    match ledger::Ledger::open(config, world_dir) {
        Ok(ledger) => Loaded::Active(Arc::new(ledger)),
        Err(err) => Loaded::Error(format!(
            "open anti-dupe ledger for {}: {err}",
            world_dir.display()
        )),
    }
}

#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod tests;
