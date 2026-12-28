//! The platform's public API: what the Horizon layer, mods and ports may use of the engine
//! (docs/layers.md#platform). The Horizon layer depends on the platform only, never on an engine
//! crate, so it can build from another repository; when it needs something the engine has, it
//! comes through here.
//!
//! Today this re-exports engine modules whole. Each one gets its own stable types as the split
//! goes on (docs/layers.md#plan, M6). The parts that pull in large engine crates sit behind
//! features (`world`, `protocol`, `prepare`, `server-files`), so a crate builds only what it uses.

/// The machine the game runs on (`horizon-system`): OS, CPU, memory, drive, power, GPU maker and
/// memory.
pub use horizon_system as system;

/// The benchmark report format and its hardware probes (`horizon-bench`).
pub use horizon_bench as bench;

/// The `.hzperf` capture contract and its files (`horizon-perf-format`).
pub use horizon_perf_format as perf_format;

/// The pinned Minecraft version: its id, protocol and data version.
pub use horizon_core::version;

/// The player's "no AI" switch, which the launcher, the game and their agent tools share.
pub use horizon_core::no_ai;
/// The staged save shared by the game and its tools for whole settings text files.
pub use horizon_core::settings_file;

/// The prepared folder's file of files (`prepared_files::FILE_NAME`).
pub use horizon_core::prepared_files;

/// Vanilla's world files, as tools outside the game read and write them.
#[cfg(feature = "world")]
pub mod world {
    pub use horizon_core::nbt;
    pub use horizon_core::position::ChunkPos;
    /// Structure placement on a mod's own terrain: register a provider whose
    /// terrain answers the biome and height questions structure starts ask.
    pub use horizon_world::worldgen::structure_terrain;
    pub use horizon_world::{compression, region, session_lock, world_storage};
}

/// What a server list and a profile head need of the network protocol.
#[cfg(feature = "protocol")]
pub mod protocol {
    pub use horizon_protocol::crypto::offline_uuid;
    /// What a server that logs players in on behalf of another (`horizon-server`'s `[proxy]`) speaks: the
    /// codecs, packets, ids, connection framing, encryption and the account-service hash; and the
    /// places a play packet names, for a mod's `connection::ClientboundRewriter`.
    pub use horizon_protocol::{
        Error, PROTOCOL_VERSION, adapter, buf, connection, crypto, ids, login_client, login_server,
        packets, places, rsa,
    };
    pub use horizon_protocol::{resolve_server_addresses, server_redirect, server_status};
}

/// The preparer: the game's files from the player's own Minecraft install.
#[cfg(feature = "prepare")]
pub use horizon_prepare as prepare;

/// A server's own files: `server.properties`, the op, white and ban lists, the user cache.
#[cfg(feature = "server-files")]
pub use horizon_server_files as server_files;

/// `java.util.Properties` and the JDK's date text, for the files a server keeps in that format.
#[cfg(feature = "server-files")]
pub use horizon_java_properties as java_properties;

/// Plugging into the game (`horizon-hooks`): implement [`hooks::Hooks`] and
/// [`hooks::register`] it before the game starts (docs/layers.md, "How a Horizon crate plugs
/// in"). The engine's dispatch side is not part of the API.
pub mod hooks {
    /// The players the game shows (`horizon_hooks::players`): the views [`Hooks::frame`] and
    /// [`Hooks::tick`] get, the pose a crate lays over a player's body, what goes by their names,
    /// the crate's sprites, the camera, and what a crate draws on them.
    pub use horizon_hooks::players::{
        BODY_PARTS, Badge, BodyPose, Bone, CameraOverride, CameraView, Frame, Gear, Kind, Light,
        Look, Mark, Mesh, Motion, NameDecoration, PartPoses, Particle, Pass, PlayerDraw,
        PlayerModel, PlayerModels, Quad, SpriteStore, Sprites, View,
    };
    pub use horizon_hooks::{
        Activity, Client, Dimension, GameMode, GetTheGame, Hooks, Play, Started, TooLate, perf,
        register, seat, tunnel,
    };
}

/// The settings store (`horizon_hooks::settings`): a crate's own `key:value` lines in the game
/// folder, loaded and saved with the player's settings (docs/layers.md, "Platform registries").
pub mod settings {
    pub use horizon_hooks::settings::{Store, register};
}

/// Generic sound controls shared with the engine (`horizon_hooks::sound`).
pub mod sound {
    pub use horizon_hooks::sound::{mod_audio_gain, set_mod_audio_gain};
}

/// Settings pages a crate adds to the options screens (docs/layers.md, "Platform registries").
pub mod pages {
    pub use horizon_hooks::pages::{Act, Label, Page, Place, Row, connect, register};
}

/// Key mappings a crate registers (docs/layers.md, "Platform registries").
pub mod actions {
    pub use horizon_hooks::actions::{Mappings, register};
}

/// The lang files with a crate's text, loaded with the game's own (docs/layers.md, "Platform
/// registries").
pub mod lang {
    pub use horizon_hooks::lang::{Files, register};
}

/// How the game draws a few things a crate may change, per player (`horizon_hooks::look`):
/// vanilla's until set.
pub mod look {
    pub use horizon_hooks::look::{Chat, Frame, Look, update};
}

/// Drawing on the HUD (docs/layers.md, "Platform registries").
pub mod hud {
    pub use horizon_hooks::hud::{Canvas, Corner, Layer, register};
}

/// Overlay screens a crate registers: opened from a key mapping, closed to play,
/// drawn over the world (docs/layers.md, "Platform registries").
pub mod screens {
    pub use horizon_hooks::screens::{Canvas, Entry, Host, Key, OverlayScreen, register};
}

/// Buttons a crate adds to the title screen (docs/layers.md, "Platform registries").
pub mod title {
    pub use horizon_hooks::title::{Button, Opens, Title, register};
}

/// The multiplayer server list as vanilla stores it (`servers.dat`): read, write, add, remove,
/// and the lock held while it is read and written back.
#[cfg(feature = "protocol")]
pub mod servers {
    pub use horizon_protocol::servers::{
        ServerEntry, ServerList, load, lock, parse_address, parse_address_with_query, prepend,
        remove_where, save,
    };
}

/// Compatibility of native patch declarations across builds of the same game.
#[cfg(all(feature = "mod-package", feature = "mod-build"))]
pub mod patch_fit;

/// Build-time mod source generation.
#[cfg(feature = "mod-build")]
pub mod mod_build {
    /// The shared mod API and source generator.
    pub use horizon_mod_api_gen as api_gen;
}

/// Mod package formats, installation, SDK metadata and registry validation.
/// Enable `mod-index`, `mod-prebuilt` or `mod-runtime-process` for the corresponding services.
#[cfg(feature = "mod-package")]
pub use horizon_mod_package as mod_package;

/// Links supplied by installed products for their built-in mod entries.
pub mod mod_links {
    pub use horizon_hooks::mod_links::{Links, register};
}

/// Source-agnostic in-game resource pack browser (`horizon_hooks::pack_browser`).
pub mod pack_browser {
    pub use horizon_hooks::pack_browser::{DownloadedPack, Filter, Hit, Provider, register};
}

/// Establish the executable stack policy before starting the game or supervisor.
pub use horizon_guest_stack::prepare_main as prepare_main_stack;
/// Run an executable's whole `main` on a main thread stack the guest fits on.
pub use horizon_guest_stack::run_main;
