//! Every built-in address of an outside service vanilla doesn't contact, in one place
//! (docs/layers.md#built-in-addresses). `tools/check_addresses.py` keeps new ones from going
//! anywhere else.
//!
//! This is a Horizon-layer crate: the engine and the platform never depend on it. Platform code
//! that talks to a service gets the address passed in from a Horizon crate.

/// Horizon's official survival server (SMP), offered once at the top of the server list by the
/// game and the launcher (`launcher/links.json` may name another). Its SRV record leads to the
/// port.
pub const OFFICIAL_SERVER: &str = "play.playhorizon.dev";

/// The official server's earlier addresses: the game and the launcher move a server list's
/// entries for them to [`OFFICIAL_SERVER`], once. A move appends the old address here (and to
/// `official_server_previous` in `launcher/links.json`).
pub const OFFICIAL_SERVER_PREVIOUS: &[&str] = &["horizon.bunchy7s.dev"];

/// Afri-Network, a partner server the game added once below the official server (#9299) until
/// the partnership ended: kept so the game can take back out the entry it added.
pub const WITHDRAWN_PARTNER_SERVER: &str = "afri-network.co.za";

/// [`OFFICIAL_SERVER`] with the port its SRV record gives, for askers that don't look SRV up
/// (the telemetry server's status checks).
pub const OFFICIAL_SERVER_STATUS: &str = "play.playhorizon.dev:24454";

/// Horizon's website, where the launcher is downloaded: the game started without its prepared
/// files sends the player there.
pub const WEBSITE: &str = "https://playhorizon.dev";

/// The launcher's download page, named when the game refuses a folder the launcher never
/// registered (a launcher too old to register it).
pub const LAUNCHER_DOWNLOAD: &str = "https://playhorizon.dev/download";

/// The CurseForge website, where the launcher opens a project's listing.
pub const CURSEFORGE: &str = "https://www.curseforge.com";

/// Modrinth's public v2 API base URL.
pub const MODRINTH_API: &str = "https://api.modrinth.com/v2";

/// Modrinth's website base URL, for project pages and listing validation.
pub const MODRINTH_SITE: &str = "https://modrinth.com";

/// Minecraft's product links, offered by the official build's Mods screen.
pub const MINECRAFT_WEBSITE: &str = "https://minecraft.net";
pub const MINECRAFT_ISSUES: &str = "https://bugs.mojang.com";

/// Microsoft's family settings page, linked when Xbox Live refuses a sign-in as a child account.
pub const MICROSOFT_FAMILY: &str = "https://account.microsoft.com/family";

/// The GitHub repository whose main branch is trusted for prebuilt native-mod base commits.
pub const HORIZON_GITHUB_REPO: &str = "horizon-rust/horizon";

/// Horizon's license, offered by the official build's Mods screen.
pub const LICENSE: &str = "https://github.com/horizon-rust/horizon/blob/main/LICENSE";
/// Horizon's issue tracker.
pub const ISSUES: &str = "https://github.com/horizon-rust/horizon/issues";
/// The guided bug-report form used by the game's Report Bugs and Mods buttons.
pub const BUG_REPORT_FORM: &str = "https://playhorizon.dev/docs/troubleshooting#report";
/// The launcher's README, linked from its settings.
pub const LAUNCHER_README: &str =
    "https://github.com/horizon-rust/horizon/blob/main/launcher/README.md";

/// This repository under its pre-GitHub host, with the separator GitLab puts after the
/// project (`/-/blob/...`): the signed release list still carries `links.docs` in this
/// form, and the launcher moves such links to [`GITHUB_REPO_PREFIX`].
pub const GITLAB_REPO_PREFIX: &str = "https://gitlab.com/horizon-rust/horizon/-/";

/// This repository on GitHub, with scheme and trailing slash: where
/// [`GITLAB_REPO_PREFIX`] links move to.
pub const GITHUB_REPO_PREFIX: &str = "https://github.com/horizon-rust/horizon/";

/// Raw repository files, followed by the commit and source path.
pub const GITHUB_RAW_REPO_PREFIX: &str = "https://raw.githubusercontent.com/horizon-rust/horizon/";

/// Modpack file hosts, including GitHub's release redirects and the loader's Maven repository.
/// The launcher and porting CLI pass this policy to the platform's checked downloader.
pub const MODPACK_DOWNLOAD_HOSTS: &[&str] = &[
    "cdn.modrinth.com",
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "gitlab.com",
    "maven.neoforged.net",
];

/// The cosmetics service: cosmetics, emotes, "Show me as a Horizon player"
/// (`HORIZON_COSMETICS_API` overrides it).
pub const COSMETICS_API: &str = "https://cosmetics2.playhorizon.dev";

/// The telemetry ingest server (`crates/horizon-telemetry-server`): opt-in telemetry, the
/// "I'm playing" ping, benchmark uploads (`HORIZON_TELEMETRY_URL` overrides it).
pub const TELEMETRY: &str = "https://telemetry.playhorizon.dev";

/// Where the launcher reads "N playing now" (`GET /v1/live`, nothing else is served there). The
/// telemetry server's count under a name of its own, so showing a number isn't taken for sending
/// telemetry (`HORIZON_TELEMETRY_URL` overrides it too).
pub const PLAYER_COUNT: &str = "https://players.playhorizon.dev";

/// The performance viewer page a saved capture opens in (`HORIZON_PERF_VIEWER` overrides it).
pub const PERF_VIEWER: &str = "https://playhorizon.dev/perf";

/// The capture upload API behind Share (`HORIZON_PERF_CAPTURES` overrides it).
pub const PERF_CAPTURES: &str = "https://playhorizon.dev/api/perf/captures";

/// Public STUN servers for Play with Friends' NAT discovery: two independent operators, so one
/// outage doesn't break discovery (`HORIZON_STUN_SERVERS` overrides them).
pub const STUN_SERVERS: &[&str] = &["stun.cloudflare.com:3478", "stun.l.google.com:19302"];

/// Play with Friends' troubleshooting page, shown to hosts nobody can reach.
pub const FRIENDS_HELP: &str =
    "https://github.com/horizon-rust/horizon/blob/main/docs/play-with-friends.md#troubleshooting";

/// Horizon community invite used by launcher defaults.
pub const COMMUNITY_DISCORD: &str = "https://discord.gg/playhorizon";

/// The sponsoring hosting provider’s referral page.
pub const HOSTING_PARTNER: &str = "https://my.sculkhosting.com/ref/horizon";

/// The official cosmetics shop.
pub const SHOP: &str = "https://playhorizon.dev/shop";

/// The official launcher installer's product home.
pub const LAUNCHER_ABOUT: &str = "https://playhorizon.dev";

/// Cargo's canonical source identity for the crates.io registry.
pub const CARGO_CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// What cargo downloads a native mod's build from: the crates, and the repositories of patched ones.
pub const CARGO_HOSTS: &[&str] = &[
    "index.crates.io",
    "static.crates.io",
    "crates.io",
    "github.com",
];

/// Where Horizon's signed lists and the files they pin are fetched from, tried in order: URL
/// templates with `{tag}` and `{file}` (`horizon_release_sign::dist::fill`). The lists name their
/// own bases; these are where a client finds the lists.
pub const DIST_BASES: &[&str] = &["https://dl.playhorizon.dev/{tag}/{file}"];

/// The pinned horizon-mixins archive the launcher downloads for `[[native.mixin]]` builds.
pub const HORIZON_MIXINS_SOURCE: &str =
    "https://codeload.github.com/horizon-rust/horizon-mixins/tar.gz";

/// Where the fork publishes each game build's mod SDK (`sdk-<build id>`) and the game releases
/// whose `sdk.json` names their build; a release's tag and file follow. `HORIZON_SDK_BASE`
/// overrides it.
pub const SDK_RELEASES: &str = "https://github.com/horizon-rust/horizon/releases/download";
