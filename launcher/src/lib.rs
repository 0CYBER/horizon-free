//! The launcher's core, shared by the GUI, the CLI and the MCP server.
pub mod account;
pub mod agents;
#[cfg(target_os = "android")]
pub mod android;
pub mod backend;
pub mod browser;
pub mod build_import;
pub mod cli_path;
pub mod data_location;
pub mod datapacks;
pub mod desktop;
pub mod desktop_seams;
pub mod developer_install;
pub mod developer_offline;
pub mod dist;
pub(crate) mod download_retry;
pub mod downloads;
pub mod effects;
pub mod export;
#[cfg(unix)]
pub mod game_app;
pub mod game_log;
pub mod game_shader_api;
pub mod github_mods;
pub mod heads;
pub mod held_update;
pub mod i18n;
pub mod import;
#[cfg(windows)]
pub mod installer;
pub mod instances;
pub mod instances_mrpack;
pub mod java;
pub mod java_launch;
pub mod launch;
pub mod launcher_log;
pub mod loaders;
#[cfg(target_os = "macos")]
mod mac_update;
pub mod min_launcher;
pub mod minecraft_versions;
pub mod modpacks;
pub mod mojang;
mod native_cache;
pub mod native_fit;
pub mod native_mods;
pub mod native_status;
pub mod nightly;
pub mod other_launchers;
pub mod packs;
pub mod pictures;
pub(crate) mod private_build_dir;
pub mod private_window;
pub mod process;
pub mod proxy;
pub mod refusals;
pub mod relocation;
pub mod router_port;
mod run_leases;
pub mod rust_toolchain;
pub mod screenshots;
pub mod server_list;
pub mod servers;
pub mod setup_args;
pub mod shop;
pub mod shortcut;
pub mod sources;
pub mod tailscale;
pub mod telemetry;
pub mod themes;
pub mod uninstall_aside;
pub mod update_handoff;
pub mod update_recovery;
pub mod version_groups;
pub mod wardrobe;
#[cfg(windows)]
mod windows_runtime;
pub mod worlds;

pub mod jars;

#[cfg(target_os = "linux")]
pub mod steam;
pub mod storage;

pub mod cache_cleanup;

pub mod bug_report;

#[cfg(test)]
mod test_lock;
#[cfg(test)]
mod test_support;
