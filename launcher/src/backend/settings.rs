//! The launcher's settings (`settings.json`): what the Settings page and `horizon-launcher settings` change.
use super::*;

/// The launcher's appearance, as older launchers saved it: a theme is one look now, and a saved
/// `light` opens on the Taiga theme (`Settings::parse`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// Follow the system's light or dark.
    System,
}

/// What the launcher's window does while the game runs, as the player picks it in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WhilePlaying {
    /// The window stays where it is.
    #[default]
    Stay,
    /// The window goes to the Dock or the taskbar, and comes back when the game closes.
    Minimize,
    /// The launcher hides (macOS only: elsewhere it minimises), and comes back when the game
    /// closes.
    Hide,
}

impl WhilePlaying {
    pub const ALL: [WhilePlaying; 3] = [Self::Stay, Self::Minimize, Self::Hide];

    /// Its name in `settings.json` and on the command line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stay => "stay",
            Self::Minimize => "minimize",
            Self::Hide => "hide",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let name = match name.as_str() {
            "minimise" => "minimize",
            "keep" | "open" | "off" => "stay",
            n => n,
        };
        Self::ALL.into_iter().find(|w| w.name() == name)
    }

    /// What this computer does for it: only macOS can hide a whole app.
    pub fn here(self) -> Self {
        match self {
            Self::Hide if !cfg!(target_os = "macos") => Self::Minimize,
            w => w,
        }
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// Compatibility selection for older launchers and Latest's installed fallback.
    pub selected: Option<String>,
    /// Compatibility record of the last version followed by the launcher.
    #[serde(default)]
    pub following: Option<String>,
    /// Older settings may hold Latest on a global pick. Once absorbed, a later install can
    /// advance Latest without turning the former build into a pin at the next start.
    #[serde(default)]
    pub instance_versions_migrated: bool,
    /// Game asset architecture. Auto preserves the launcher's process-architecture behavior.
    #[serde(default)]
    pub game_architecture: GameArchitecture,
    /// The instance Play starts (`instances`), by id. Unset means Horizon, the game's home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub minecraft_dir: Option<PathBuf>,
    pub server_dir: Option<PathBuf>,
    /// Horizon-free: the folder the game keeps its saves and options.txt in (`game_home`), where
    /// vanilla's launcher has "Game directory". Unset is the default game home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_dir: Option<PathBuf>,
    /// Unset means on: only a player who turned it off has `false` here. 0.1.1 wrote its
    /// `auto_install` (off by default) for everyone, so this is a new key and that one is ignored.
    #[serde(default)]
    pub install_new_versions: Option<bool>,
    /// Unset means on: after an install the launcher deletes the release versions nothing needs
    /// (`prune_old_versions`). Only a player who turned it off has `false` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prune_old_versions: Option<bool>,
    /// Whether Versions and Instance Settings list older, unsupported Minecraft versions.
    /// Off by default so only the current Minecraft version (plus any already-installed or
    /// pinned older version) is shown unless the player opts in.
    #[serde(default)]
    pub show_outdated_versions: bool,
    /// How many of the newest release versions pruning keeps. Unset means [`KEEP_NEWEST`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_versions: Option<usize>,
    /// Linux: whether the launcher keeps its entry in the applications menu (`desktop`). Unset
    /// means yes; removing the entry stores `false`, so it doesn't come back on the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_entry: Option<bool>,
    /// macOS: whether the launcher keeps its command line tool on the PATH (`cli_path`). Unset
    /// means yes; taking it away stores `false`, so it isn't linked again on the next start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<bool>,
    /// Extra arguments for the game's command line, as one line (see [`split_args`]). Empty by
    /// default. Appended after the launcher's own arguments, so they can add to or override them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub game_args: String,
    /// The proxy every download goes through (`proxy`), such as `http://127.0.0.1:7890` or
    /// `socks5://127.0.0.1:1080`.
    /// Unset means none: the environment's `HTTPS_PROXY` and `HTTP_PROXY` apply instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_cert_path: Option<String>,
    /// Only read to move an old light appearance to the Taiga theme (`parse`): always dark now,
    /// a theme being one look.
    #[serde(default)]
    pub appearance: Appearance,
    /// The player has read what the "I'm playing" ping holds (`telemetry::PING`): on the
    /// first-run question, or on the Play page once if they answered that before it existed.
    #[serde(default)]
    pub ping_notice_seen: bool,
    /// The player turned the anonymous "I'm playing" ping off (`telemetry::PING`): the game is
    /// started with `HORIZON_NO_HEARTBEAT`. On by default, as upstream sends it.
    #[serde(default)]
    pub ping_off: bool,
    /// The look's flourishes, each on or off (`effects`): glow, gradients, the hover shine.
    #[serde(default)]
    pub effects: crate::effects::Effects,
    /// The player has been through the first-run welcome (theme, accent, effects).
    #[serde(default)]
    pub welcomed: bool,
    /// The player without an account that owns the game has read, once, why the launcher needs
    /// one now (the owner gate's screen).
    #[serde(default)]
    pub owner_notice_seen: bool,
    /// Seconds elapsed over every start, up to `partner::SEEN_BEFORE_HIDE`: only then can the
    /// player hide the Servers page's partner banner.
    #[serde(default)]
    pub partner_seen_secs: u64,
    /// The player hid the Servers page's partner banner for good.
    #[serde(default)]
    pub partner_hidden: bool,
    /// What the window does while the game runs. Stays by default.
    #[serde(default)]
    pub while_playing: WhilePlaying,
    /// The accent colour on top of the appearance (`themes::Accent`). Horizon's violet by default.
    #[serde(default)]
    pub accent: crate::themes::Accent,
    /// How much white the glass look's plates take, in percent (the mockup's Glass, 0 to 16).
    /// Unset is the mockup's 6.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glass: Option<f32>,
    /// How much the glass look's plates blur the scene behind them, in px (0 to 48). Unset is
    /// the mockup's 24.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blur: Option<f32>,
    /// The launcher theme (`themes::theme`): its sky behind the light appearance. Unset is
    /// Horizon's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// The cheaper scene for older computers (a lower-resolution sky, a box blur, the scene
    /// following the mouse less often and resizes baked in the background). Unset is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performance: Option<bool>,
    /// Home's background: a picture the player picked, kept in the data folder under this name
    /// (`themes::keep_background`). Unset shows Horizon's landscape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// The window's language. Unset follows the system's (`i18n::Language::system`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<crate::i18n::Language>,
    /// Whether what the browser installed from Horizon's registry updates by itself, at start
    /// and before Play (`browser::horizon::auto`). Unset is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mods_auto_update: Option<bool>,
    /// First-use native code permission for this launcher install, Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_mods_allowed_at: Option<u64>,
    /// Mod ids track individual packages for install toggles. Reserved
    /// !native-v1: keys track one exact approved group per operation and
    /// instance. Legacy ids alone cannot authorize a build.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub native_mod_consents: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Mark the legacy migration complete without turning any installed file into a grant.
    #[serde(default)]
    pub native_consents_migrated: bool,
    /// Managed cache limit in GiB (unset: 25; zero: no automatic cleanup). Player data isn't cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_limit_gib: Option<u64>,
    /// The accent picked under each launcher theme, by its id (`themes::HORIZON` for Horizon's
    /// own), so going back to a theme brings back its colour. A launcher older than this map
    /// drops it when it saves: the themes then only start from their own accents again.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub theme_accents: std::collections::BTreeMap<String, crate::themes::Accent>,
    /// Reduced motion: unset follows the system's, true keeps the launcher still, false lets it
    /// move even when the system asks for less.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce_motion: Option<bool>,
    /// A hosted server's port is opened on the router by itself while it runs (`router_port`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub router_port: bool,
    /// Developer options (hidden: seven clicks on the sidebar's launcher version reveal them):
    /// offline names play without an account that owns the game, in the window only
    /// (`account::Accounts::play_as_with`, `account::launch_for_game`). Never a download: the game still
    /// comes from the player's own install. Off by default, and absent from the file while off.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dev_offline: bool,
}

/// Writes `bytes` to `path`, owner-only on Unix (`0600`): `settings.json` can hold a proxy's
/// user name and password, and it reaches its name by a rename of this file. The mode is set
/// before the bytes are written (and again on a file a crashed save left behind, whose mode
/// creation alone would not tighten), so the bytes never sit in a wider file. On Windows the
/// file inherits the data folder's ACLs, as `fs::write` did.
fn write_owner_only(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)
}

impl Settings {
    /// Takes the selection (`selected`, `following`) as `saved` has it: what the command line,
    /// or another window, saved meanwhile.
    pub fn selection_from(&mut self, saved: &Settings) {
        // Unchanged is the usual case (a poll that found the same file): don't free and
        // re-copy strings that already hold the saved value.
        if self.selected != saved.selected {
            self.selected = saved.selected.clone();
        }
        if self.following != saved.following {
            self.following = saved.following.clone();
        }
    }

    /// Remember an explicit approval; merely finding an installed toolchain never grants it.
    pub fn allow_native_mods(&mut self) -> Result<(), String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs();
        self.edit_consents(|saved| saved.native_mods_allowed_at = Some(now))
    }

    /// Edits the saved native-mod permission and takes the result: a stale copy of the other
    /// settings, or of a consent revoked elsewhere, is never written back.
    pub(crate) fn edit_consents(&mut self, change: impl FnOnce(&mut Self)) -> Result<(), String> {
        let saved = Self::edit(|saved| {
            change(saved);
            Ok(true)
        })?;
        self.take_consents(saved);
        Ok(())
    }

    fn take_consents(&mut self, from: Self) {
        self.native_mods_allowed_at = from.native_mods_allowed_at;
        self.native_mod_consents = from.native_mod_consents;
        self.native_consents_migrated = from.native_consents_migrated;
    }

    /// Whether the player consented to native mod `id` as it now stands: the recorded digest
    /// of its files is exactly `digest`.
    pub fn native_mod_consented(&self, id: &str, digest: &str) -> bool {
        self.native_mod_consents
            .get(id)
            .is_some_and(|d| d.contains(digest))
    }

    /// Record consent to each of `mods` (`id`, file digest) as it now stands, and the global
    /// first-use permission with it; saved before returning.
    pub fn record_native_mod_consents(&mut self, mods: &[(String, String)]) -> Result<(), String> {
        self.record_reviewed_consents(mods, self.native_mods_allowed_at)
    }

    /// Read the permission when a build question opens, even in a stale window.
    pub fn native_permission() -> Result<Option<u64>, String> {
        Ok(Self::load_checked()?.native_mods_allowed_at)
    }

    /// Compare under the same lock as the write. Only a first-use question can
    /// enable native code when the permission is absent.
    pub fn record_reviewed_consents(
        &mut self,
        mods: &[(String, String)],
        observed: Option<u64>,
    ) -> Result<(), String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| error.to_string())?
            .as_secs();
        let mut changed = false;
        let saved = Self::edit(|saved| {
            if saved.native_mods_allowed_at != observed {
                changed = true;
                return Ok(false);
            }
            saved.native_mods_allowed_at.get_or_insert(now);
            saved.record_consents(mods);
            saved.native_consents_migrated = true;
            Ok(true)
        })?;
        self.take_consents(saved);
        if changed {
            return Err(crate::i18n::tr(
                "Native mod permission changed. Review the mods again before allowing them.",
            )
            .into());
        }
        Ok(())
    }

    /// Install toggles may cover more than one package digest. Build approval
    /// covers only the latest group for that operation and instance. Replacing
    /// its sources also retires the previous dependency approval.
    pub(crate) fn record_consents(&mut self, mods: &[(String, String)]) {
        for (id, digest) in mods {
            if id.starts_with("!native-v1:") {
                if !self.native_mod_consented(id, digest) {
                    self.native_mod_consents.remove(&format!("{id}:registry"));
                }
                self.native_mod_consents
                    .insert(id.clone(), [digest.clone()].into());
            } else {
                self.native_mod_consents
                    .entry(id.clone())
                    .or_default()
                    .insert(digest.clone());
            }
        }
    }

    /// The saved settings. Only reads: a file from before `following` is migrated in memory
    /// ([`Settings::adopt_legacy_selection`] against what is installed now), and written as such
    /// at the next save.
    pub fn load() -> Self {
        Self::load_from(&data_dir().join("settings.json"))
    }

    pub(super) fn load_from(path: &Path) -> Self {
        let text = fs::read_to_string(path).unwrap_or_default();
        Self::from_saved(&text, installed).0
    }

    /// Reads settings for operations that must preserve existing data on any read failure.
    pub(crate) fn load_checked() -> Result<Self, String> {
        Self::read_checked(&data_dir().join("settings.json"), Self::parse_checked)
    }

    fn read_checked(
        path: &Path,
        parse: impl FnOnce(&str) -> serde_json::Result<Self>,
    ) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => Ok(Self {
                instance_versions_migrated: true,
                ..Self::default()
            }),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// The saved settings when an install of a version just ended, `before` being what was
    /// installed before it. A file from before `following` is judged against `before`, as the
    /// update rule of launchers before it judged it before moving the selection: against the list
    /// with the new version in it, a follower would read as a pick. [`Settings::apply_install`]
    /// then decides, and the caller's save writes `following` from then on.
    pub fn load_for_install(before: &[String]) -> Self {
        Self::load_for_install_from(&data_dir().join("settings.json"), before)
    }

    pub(super) fn load_for_install_from(path: &Path, before: &[String]) -> Self {
        let text = fs::read_to_string(path).unwrap_or_default();
        Self::from_saved(&text, || before.to_vec()).0
    }

    /// The settings saved as `text`, and whether it is a file from before `following`, whose
    /// selection is then judged against `installed` (read only for such a file).
    fn from_saved(text: &str, installed: impl FnOnce() -> Vec<String>) -> (Self, bool) {
        let mut settings = Self::parse(text);
        // Horizon-free: offline play works without a Microsoft account, in the window and the CLI.
        settings.dev_offline = OFFLINE_PLAY;
        // Horizon-free: no sponsor, so the partner plate is off and cannot be turned back on.
        if !PARTNER_BANNERS {
            settings.partner_hidden = true;
        }
        if text.is_empty() {
            // A fresh launcher has no global pick to absorb.
            settings.instance_versions_migrated = true;
        }
        let legacy = settings.follow_legacy_selection(text, installed);
        (settings, legacy)
    }

    fn follow_legacy_selection(
        &mut self,
        text: &str,
        installed: impl FnOnce() -> Vec<String>,
    ) -> bool {
        // Only whether `following` is there matters (`"following": null` was written, so it
        // counts as present), so a presence-only probe reads the file skipping every other
        // value instead of retaining a second, whole `Value` tree -- a map node and a string
        // per leaf, consent digests included -- beside the settings just parsed. A duplicate
        // `following` key fails the probe, as the old tree's `contains_key` also answered
        // present; a non-object or unreadable file fails it too, likewise not legacy.
        #[derive(Default)]
        enum Following {
            #[default]
            Missing,
            Present,
        }
        // Map-only on purpose: a derived probe struct also reads a JSON
        // array positionally, so `[]` would probe as "field missing"
        // (legacy) where the old tree answered not-legacy for every
        // non-object. Values are skipped unseen (a written `null` counts
        // as present, like any other value).
        impl<'de> serde::Deserialize<'de> for Following {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                struct PresenceMap;
                impl<'de> serde::de::Visitor<'de> for PresenceMap {
                    type Value = Following;

                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a settings object")
                    }

                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> Result<Following, A::Error> {
                        let mut found = Following::Missing;
                        while let Some(key) = map.next_key::<String>()? {
                            let is_following = key == "following";
                            map.next_value::<serde::de::IgnoredAny>()?;
                            if is_following {
                                if matches!(found, Following::Present) {
                                    return Err(serde::de::Error::duplicate_field("following"));
                                }
                                found = Following::Present;
                            }
                        }
                        Ok(found)
                    }
                }
                deserializer.deserialize_map(PresenceMap)
            }
        }
        let legacy = matches!(
            serde_json::from_str::<Following>(text),
            Ok(Following::Missing)
        );
        if legacy
            && self
                .selected
                .as_deref()
                .is_some_and(|s| crate::nightly::date_of(s).is_some())
        {
            self.adopt_legacy_selection(&installed());
        }
        legacy
    }

    /// Settles the selection after `tag` was installed for `cause`, `installed` being every
    /// installed version newest first and `before` the same without `tag`
    /// ([`selection_after_install`]). True when it changed; the caller saves.
    pub fn apply_install(
        &mut self,
        tag: &str,
        before: &[String],
        installed: &[String],
        cause: InstallCause,
    ) -> bool {
        let Some(follow) = selection_after_install(
            self.selected.as_deref(),
            self.following.as_deref(),
            tag,
            before,
            installed,
            cause,
        ) else {
            return false;
        };
        self.selected = Some(tag.to_owned());
        self.following = follow.then(|| tag.to_owned());
        true
    }

    /// A settings file from before `following`: its selection follows when it is the newest
    /// installed Nightly. That is exactly when the update rule of launchers before it moved the
    /// selection on ([`select_after_update`]), so those players keep the behaviour they had; it
    /// can't tell a pick of the newest from following, and doesn't need to. An older one stays a
    /// pick.
    pub(crate) fn adopt_legacy_selection(&mut self, installed: &[String]) {
        let newest = installed
            .iter()
            .find(|t| crate::nightly::date_of(t).is_some());
        if self.following.is_none() && newest.is_some() && newest == self.selected.as_ref() {
            self.following = self.selected.clone();
        }
    }

    /// Keeps the selection if `installed` (newest first) still has it; else the newest, which
    /// the launcher chose and so follows. Both fields change together, so a save in between never
    /// writes one without the other.
    pub fn keep_installed_selection(&mut self, installed: &[String]) {
        if self
            .selected
            .as_ref()
            .is_none_or(|s| !installed.contains(s))
        {
            self.selected = crate::nightly::latest_for(installed, None);
            self.following = self.selected.clone();
        }
    }
    pub fn parse(text: &str) -> Self {
        Self::parse_checked(text).unwrap_or_default()
    }

    fn parse_checked(text: &str) -> serde_json::Result<Self> {
        // The common case is a file this launcher wrote: every field already the type it
        // declares, so it reads straight into the struct in one pass. The tolerant path
        // below used to be the only one, and it costs a whole `Value` tree (a map node and
        // a string allocation per leaf) plus a second traversal to convert it, for every
        // start. Anything the direct read rejects -- a bad appearance, a non-boolean
        // effect flag, a non-numeric `glass` -- is exactly what the tolerant
        // path salvages field by field, so a direct failure falls through to it unchanged
        // rather than losing the rest. A direct success needs no tidying: every field it
        // accepted is one the tolerant path would have kept as it stands -- with one
        // exception. serde reads a struct from a JSON array by position, so the direct
        // read accepts `"effects": [false, false, false]` as three flags off, where the
        // tolerant path drops a non-object `effects` and keeps the default (all on). The
        // forms can only disagree when the direct read turned something off, so a probe
        // that reads only `effects` as a `Value` runs just then (however the key is
        // spelled) and sends the array form through the tolerant path as before; an
        // array that reads to all-on matches the default either way.
        fn effects_is_array(text: &str) -> bool {
            #[derive(serde::Deserialize)]
            struct EffectsForm {
                effects: Option<serde_json::Value>,
            }
            serde_json::from_str::<EffectsForm>(text)
                .ok()
                .and_then(|probe| probe.effects)
                .is_some_and(|v| v.is_array())
        }
        if let Ok(mut settings) = serde_json::from_str::<Self>(text) {
            if settings.effects == crate::effects::Effects::ALL || !effects_is_array(text) {
                look_settings::settle(&mut settings);
                return Ok(settings);
            }
        }
        let mut value = serde_json::from_str::<serde_json::Value>(text)?;
        if let Some(fields) = value.as_object_mut() {
            // Borrowed, not cloned: the checks only ask whether the value reads as the type.
            use serde::Deserialize as _;
            // An appearance from a newer launcher is Dark, not a reason to lose every setting.
            if fields
                .get("appearance")
                .is_some_and(|a| Appearance::deserialize(a).is_err())
            {
                fields.remove("appearance");
            }
            if fields
                .get("while_playing")
                .is_some_and(|w| WhilePlaying::deserialize(w).is_err())
            {
                fields.remove("while_playing");
            }
            if fields
                .get("game_architecture")
                .is_some_and(|a| GameArchitecture::deserialize(a).is_err())
            {
                fields.remove("game_architecture");
            }
            if fields
                .get("accent")
                .is_some_and(|a| crate::themes::Accent::deserialize(a).is_err())
            {
                fields.remove("accent");
            }
            // A glass or blur that isn't a number is the default, not a reason to lose the rest.
            for key in ["glass", "blur"] {
                if fields.get(key).is_some_and(|v| !v.is_number()) {
                    fields.remove(key);
                }
            }
            look_settings::tidy(fields);
            // The rest of the fields, each dropped alone when it isn't what it says, for the
            // same reason: one mistyped value must not lose every setting at the next save.
            fn drop_bad<T: serde::de::DeserializeOwned>(
                fields: &mut serde_json::Map<String, serde_json::Value>,
                key: &str,
            ) {
                if fields
                    .get(key)
                    .is_some_and(|v| serde_json::from_value::<T>(v.clone()).is_err())
                {
                    fields.remove(key);
                }
            }
            drop_bad::<Option<String>>(fields, "selected");
            drop_bad::<Option<String>>(fields, "following");
            drop_bad::<bool>(fields, "instance_versions_migrated");
            drop_bad::<Option<String>>(fields, "instance");
            drop_bad::<std::path::PathBuf>(fields, "minecraft_dir");
            drop_bad::<std::path::PathBuf>(fields, "server_dir");
            drop_bad::<Option<bool>>(fields, "install_new_versions");
            drop_bad::<Option<bool>>(fields, "prune_old_versions");
            drop_bad::<bool>(fields, "show_outdated_versions");
            drop_bad::<Option<usize>>(fields, "keep_versions");
            drop_bad::<Option<bool>>(fields, "desktop_entry");
            drop_bad::<Option<bool>>(fields, "cli_path");
            drop_bad::<String>(fields, "game_args");
            drop_bad::<Option<String>>(fields, "proxy");
            drop_bad::<bool>(fields, "ping_notice_seen");
            drop_bad::<bool>(fields, "ping_off");
            drop_bad::<bool>(fields, "welcomed");
            drop_bad::<bool>(fields, "owner_notice_seen");
            drop_bad::<u64>(fields, "partner_seen_secs");
            drop_bad::<bool>(fields, "partner_hidden");
            drop_bad::<Option<String>>(fields, "theme");
            drop_bad::<Option<bool>>(fields, "performance");
            drop_bad::<bool>(fields, "router_port");
            drop_bad::<Option<String>>(fields, "background");
            drop_bad::<Option<bool>>(fields, "mods_auto_update");
            drop_bad::<Option<u64>>(fields, "native_mods_allowed_at");
            // Never ask an older launcher to repeat its global-permission migration.
            if fields
                .get("native_consents_migrated")
                .is_some_and(|v| !v.is_boolean())
            {
                fields.insert(
                    "native_consents_migrated".into(),
                    serde_json::Value::Bool(true),
                );
            }
            drop_bad::<Option<u64>>(fields, "cache_limit_gib");
            // Consents keep the entries that are digest lists; a map that isn't one goes whole.
            match fields.get_mut("native_mod_consents") {
                Some(serde_json::Value::Object(consents)) => consents.retain(|_, digests| {
                    serde_json::from_value::<std::collections::BTreeSet<String>>(digests.clone())
                        .is_ok()
                }),
                Some(_) => {
                    fields.remove("native_mod_consents");
                }
                None => {}
            }
            // A language this launcher doesn't have yet follows the system's.
            if fields
                .get("language")
                .is_some_and(|l| Option::<crate::i18n::Language>::deserialize(l).is_err())
            {
                fields.remove("language");
            }
        }
        let mut settings: Self = serde_json::from_value(value)?;
        look_settings::settle(&mut settings);
        Ok(settings)
    }
    /// Whether the launcher keeps its entry in the applications menu (Linux).
    pub fn desktop_entry(&self) -> bool {
        self.desktop_entry.unwrap_or(true)
    }
    /// Whether the launcher keeps its command line tool on the PATH (macOS).
    pub fn cli_path(&self) -> bool {
        self.cli_path.unwrap_or(true)
    }
    /// The window's language: the one picked, else the system's.
    pub fn language(&self) -> crate::i18n::Language {
        self.language.unwrap_or_else(crate::i18n::Language::system)
    }
    /// Whether new Horizon versions are installed automatically.
    pub fn auto_install(&self) -> bool {
        self.install_new_versions.unwrap_or(true)
    }
    /// Whether old versions are deleted after an install.
    pub fn auto_prune(&self) -> bool {
        self.prune_old_versions.unwrap_or(true)
    }
    /// The plates' white as a fraction (0 to 0.16): [`glass`](Self::glass) in percent.
    pub fn glass_tint(&self) -> f32 {
        self.glass
            .filter(|v| v.is_finite())
            .map_or(horizon_theme::glass::TINT, |v| v.clamp(0., 16.) / 100.)
    }
    /// The plates' blur in px (0 to 48).
    pub fn glass_blur(&self) -> f32 {
        self.blur
            .filter(|v| v.is_finite())
            .map_or(horizon_theme::glass::BLUR, |v| v.clamp(0., 48.))
    }
    /// Whether the cheaper scene is on ([`performance`](Self::performance)).
    pub fn performance(&self) -> bool {
        self.performance.unwrap_or(false)
    }
    /// Registry mods update by themselves ([`Settings::mods_auto_update`]): on unless turned off.
    pub fn auto_updates_mods(&self) -> bool {
        self.mods_auto_update.unwrap_or(true)
    }
    /// How many of the newest release versions pruning keeps: at least the newest.
    pub fn keep_newest(&self) -> usize {
        self.keep_versions.unwrap_or(KEEP_NEWEST).max(1)
    }
    pub fn save(&self) -> Result<(), String> {
        self.save_in(&data_dir())
    }

    fn save_in(&self, dir: &Path) -> Result<(), String> {
        let _guard = Self::lock(dir)?;
        Self::write_locked(dir, self)
    }

    fn fields(&self) -> Result<serde_json::Map<String, serde_json::Value>, String> {
        match serde_json::to_value(self).map_err(|e| e.to_string())? {
            serde_json::Value::Object(fields) => Ok(fields),
            _ => unreachable!("Settings serializes as an object"),
        }
    }

    /// Edit only the requested keys under the writer lock. Keep fields from newer
    /// launchers and initialize a missing file with the usual first-run settings.
    fn edit_fields(
        change: impl FnOnce(Self, &mut serde_json::Map<String, serde_json::Value>) -> bool,
    ) -> Result<(), String> {
        let dir = data_dir();
        let _guard = Self::lock(&dir)?;
        let mut existing = None;
        let saved = Self::read_checked(&dir.join("settings.json"), |text| {
            let saved = Self::parse_checked(text)?;
            existing = Some(serde_json::from_str(text)?);
            Ok(saved)
        })?;
        let mut fields = match existing {
            Some(fields) => fields,
            None => saved.fields()?,
        };
        if change(saved, &mut fields) {
            Self::write_locked(&dir, &fields)?;
        }
        Ok(())
    }

    /// Refresh the selection older launchers read. An update uses the pre-download
    /// list to recognize a legacy follower.
    pub(super) fn edit_selection(
        before: Option<&[String]>,
        change: impl FnOnce(&mut Self) -> bool,
    ) -> Result<(), String> {
        Self::edit_fields(|mut saved, fields| {
            if let Some(before) = before.filter(|_| !fields.contains_key("following")) {
                saved.adopt_legacy_selection(before);
            }
            if !change(&mut saved) {
                return false;
            }
            fields.insert("selected".into(), saved.selected.into());
            fields.insert("following".into(), saved.following.into());
            true
        })
    }

    pub fn set_desktop_entry(enabled: bool) -> Result<(), String> {
        Self::edit_fields(|_, fields| {
            fields.insert("desktop_entry".into(), enabled.into());
            true
        })
    }

    pub fn set_cli_path(enabled: bool) -> Result<(), String> {
        Self::edit_fields(|_, fields| {
            fields.insert("cli_path".into(), enabled.into());
            true
        })
    }

    /// Reads and edits the current settings under the same lock used to replace them.
    /// Return true from the edit to save its result.
    pub fn edit(change: impl FnOnce(&mut Self) -> Result<bool, String>) -> Result<Self, String> {
        Self::edit_in(&data_dir(), change)
    }

    fn edit_in(
        dir: &Path,
        change: impl FnOnce(&mut Self) -> Result<bool, String>,
    ) -> Result<Self, String> {
        let _guard = Self::lock(dir)?;
        let mut settings = Self::read_checked(&dir.join("settings.json"), |text| {
            let mut settings = Self::parse_checked(text)?;
            settings.follow_legacy_selection(text, || installed_in(&dir.join("versions")));
            Ok(settings)
        })?;
        if change(&mut settings)? {
            Self::write_locked(dir, &settings)?;
        }
        Ok(settings)
    }

    /// Saves the window's edits since its last successful save. Other fields come from disk.
    pub fn save_changes(&mut self, baseline: &mut Self) -> Result<(), String> {
        self.save_changes_in(&data_dir(), baseline)
    }

    fn save_changes_in(&mut self, dir: &Path, baseline: &mut Self) -> Result<(), String> {
        use serde_json::Value;

        let before = baseline.fields()?;
        let after = self.fields()?;
        let saved = Self::edit_in(dir, |saved| {
            let mut merged = saved.fields()?;
            let selection_changed =
                self.selected != baseline.selected || self.following != baseline.following;
            for key in before
                .keys()
                .chain(after.keys().filter(|key| !before.contains_key(*key)))
            {
                // Native permission has its own explicit writes. The selection fields, on
                // the other hand, must be written together when the window changes either.
                if matches!(
                    key.as_str(),
                    "native_mods_allowed_at"
                        | "native_mod_consents"
                        | "native_consents_migrated"
                        | "effects"
                        | "theme"
                        | "accent"
                        | "theme_accents"
                ) {
                    continue;
                }
                if before.get(key) == after.get(key)
                    && !(selection_changed && matches!(key.as_str(), "selected" | "following"))
                {
                    continue;
                }
                match after.get(key) {
                    Some(value) => {
                        merged.insert(key.clone(), value.clone());
                    }
                    None => {
                        merged.remove(key);
                    }
                }
            }
            let mut merged: Self =
                serde_json::from_value(Value::Object(merged)).map_err(|e| e.to_string())?;
            // Each effect switch can be edited independently.
            for (flag, _, _) in crate::effects::Effects::LIST {
                let value = self.effects.get(flag);
                if value != baseline.effects.get(flag) {
                    merged.effects.set(flag, value);
                }
            }
            merged.merge_theme_edits(baseline, self);
            // A migration refused by the disk at startup must not restore stale grants.
            merged.native_consents_migrated |= self.native_consents_migrated;
            *saved = merged;
            Ok(true)
        })?;
        if self.theme != baseline.theme {
            self.accent = saved.accent;
            self.theme_accents = saved.theme_accents;
        }
        *baseline = self.clone();
        Ok(())
    }

    fn merge_theme_edits(&mut self, baseline: &Self, window: &Self) {
        use crate::themes::{accent_key, starting_accent};

        let saved_theme = accent_key(self.theme.as_deref());
        let old_window_theme = accent_key(baseline.theme.as_deref());
        let window_theme = accent_key(window.theme.as_deref());
        let switched = window.theme != baseline.theme;
        // A theme switch remembers the departing color. Resetting the look clears it.
        if switched
            && saved_theme != window_theme
            && (saved_theme != old_window_theme || window.theme_accents.contains_key(saved_theme))
        {
            self.theme_accents
                .insert(saved_theme.to_owned(), self.accent);
        }

        self.theme_accents.retain(|theme, _| {
            !baseline.theme_accents.contains_key(theme) || window.theme_accents.contains_key(theme)
        });
        for (theme, &accent) in &window.theme_accents {
            // Switching stores the departing theme's displayed color. A stale copy of
            // that color is not a new edit.
            let before = if switched && theme == old_window_theme {
                Some(baseline.accent)
            } else {
                baseline.theme_accents.get(theme).copied()
            };
            if before != Some(accent) {
                if theme == saved_theme {
                    self.accent = accent;
                }
                self.theme_accents.insert(theme.clone(), accent);
            }
        }
        if switched {
            if saved_theme != window_theme {
                self.accent = starting_accent(window.theme.as_deref(), &self.theme_accents);
            }
            self.theme.clone_from(&window.theme);
        }

        // Selecting another theme loads its color. Only a separate color change should
        // replace the latest choice for that theme.
        let before = if window_theme == old_window_theme {
            baseline.accent
        } else {
            starting_accent(window.theme.as_deref(), &baseline.theme_accents)
        };
        if window.accent != before {
            if window_theme == accent_key(self.theme.as_deref()) {
                self.accent = window.accent;
            } else {
                self.theme_accents
                    .insert(window_theme.to_owned(), window.accent);
            }
        }
    }

    fn lock(dir: &Path) -> Result<fs::File, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        lock_update(&dir.join("settings.lock"))
    }

    fn write_locked(dir: &Path, settings: &impl serde::Serialize) -> Result<(), String> {
        // A write that stops halfway leaves settings.json unreadable, and `load` answers
        // defaults for it: the file is replaced only once it is whole.
        let path = dir.join("settings.json");
        let tmp = dir.join(format!("settings.{}.tmp", std::process::id()));
        let json =
            serde_json::to_vec_pretty(settings).map_err(|e| format!("{}: {e}", path.display()))?;
        let written = write_owner_only(&tmp, &json).and_then(|()| fs::rename(&tmp, &path));
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{}: {e}", path.display()));
        }
        // Horizon-free: `game_home` reads `game_dir` from the file just replaced.
        *super::GAME_DIR.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_window_saves_only_its_edits() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let file = dir.join("settings.json");
        fs::write(
            &file,
            r#"{"keep_versions":3,"show_outdated_versions":true,"effects":{"glow":false,"sheen":true}}"#,
        )
        .unwrap();
        let mut window = Settings::load_from(&file);
        let mut baseline = window.clone();
        Settings::edit_in(dir, |saved| {
            saved.keep_versions = Some(6);
            saved.effects.sheen = false;
            Ok(true)
        })
        .unwrap();

        window.show_outdated_versions = false;
        window.effects.glow = true;
        window.save_changes_in(dir, &mut baseline).unwrap();

        let saved = Settings::load_from(&file);
        assert_eq!(saved.keep_versions, Some(6));
        assert!(!saved.show_outdated_versions);
        assert!(saved.effects.glow);
        assert!(!saved.effects.sheen);
    }

    #[test]
    fn stale_window_remembers_its_accent_under_its_own_theme() {
        use crate::themes::{starting_accent, Accent};

        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let mut window = Settings {
            theme: Some("first_light".into()),
            accent: Accent::RED,
            theme_accents: [("nord".into(), Accent::BLUE)].into(),
            ..Settings::default()
        };
        window.save_in(dir).unwrap();
        let mut baseline = window.clone();
        Settings::edit_in(dir, |saved| {
            saved
                .theme_accents
                .insert("first_light".into(), Accent::RED);
            saved.theme = Some("nord".into());
            saved.accent = Accent::BLUE;
            Ok(true)
        })
        .unwrap();

        window.accent = Accent::GREEN;
        window.save_changes_in(dir, &mut baseline).unwrap();

        let saved = Settings::load_from(&dir.join("settings.json"));
        assert_eq!(saved.theme.as_deref(), Some("nord"));
        assert_eq!(saved.accent, Accent::BLUE);
        assert_eq!(
            starting_accent(Some("first_light"), &saved.theme_accents),
            Accent::GREEN
        );
    }

    #[test]
    fn stale_window_switches_themes_using_the_latest_accents() {
        use crate::themes::{starting_accent, Accent};

        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let mut window = Settings {
            theme: Some("first_light".into()),
            accent: Accent::RED,
            theme_accents: [("nord".into(), Accent::BLUE)].into(),
            ..Settings::default()
        };
        window.save_in(dir).unwrap();
        let mut baseline = window.clone();
        Settings::edit_in(dir, |saved| {
            saved.accent = Accent::GREEN;
            saved.theme_accents.insert("nord".into(), Accent::TEAL);
            Ok(true)
        })
        .unwrap();

        window
            .theme_accents
            .insert("first_light".into(), Accent::RED);
        window.theme = Some("nord".into());
        window.accent = Accent::BLUE;
        window.save_changes_in(dir, &mut baseline).unwrap();

        let saved = Settings::load_from(&dir.join("settings.json"));
        assert_eq!(saved.theme.as_deref(), Some("nord"));
        assert_eq!(saved.accent, Accent::TEAL);
        assert_eq!(window.accent, Accent::TEAL);
        assert_eq!(
            starting_accent(Some("first_light"), &saved.theme_accents),
            Accent::GREEN
        );
    }

    #[test]
    fn an_unrelated_save_keeps_the_accent_picked_after_returning_to_a_theme() {
        use crate::themes::Accent;

        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        // Back on nord, which still remembers the color it had when it was last left.
        let mut window = Settings {
            theme: Some("nord".into()),
            accent: Accent::BLUE,
            theme_accents: [("nord".into(), Accent::BLUE)].into(),
            ..Settings::default()
        };
        window.save_in(dir).unwrap();
        let mut baseline = window.clone();
        window.accent = Accent::GREEN;
        window.save_changes_in(dir, &mut baseline).unwrap();
        window.keep_versions = Some(6);
        window.save_changes_in(dir, &mut baseline).unwrap();

        let saved = Settings::load_from(&dir.join("settings.json"));
        assert_eq!(saved.accent, Accent::GREEN);
        assert_eq!(saved.keep_versions, Some(6));
    }

    #[test]
    fn a_window_save_keeps_a_revoked_consent_revoked_and_finishes_a_failed_migration() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let digest = ("helper".to_string(), "0".repeat(64));
        let mut window = Settings::default();
        window.save_in(dir).unwrap();
        let mut baseline = window.clone();
        // The disk refused the migration at startup, so it stands in memory only.
        window.native_mods_allowed_at = Some(1);
        window.record_consents(std::slice::from_ref(&digest));
        crate::native_status::migrate_native_consents(&mut window);
        window.save_changes_in(dir, &mut baseline).unwrap();
        let file = dir.join("settings.json");
        let saved = Settings::load_from(&file);
        assert!(saved.native_consents_migrated && saved.native_mod_consents.is_empty());

        Settings::edit_in(dir, |saved| {
            saved.native_mods_allowed_at = None;
            saved.native_mod_consents.clear();
            Ok(true)
        })
        .unwrap();
        window.keep_versions = Some(6);
        window.save_changes_in(dir, &mut baseline).unwrap();
        let saved = Settings::load_from(&file);
        assert_eq!(saved.native_mods_allowed_at, None);
        assert!(saved.native_mod_consents.is_empty());
    }

    #[test]
    fn retry_applies_the_unsaved_edit_to_the_newest_settings() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let file = dir.join("settings.json");
        let initial = r#"{"keep_versions":3,"while_playing":"stay"}"#;
        fs::write(&file, initial).unwrap();
        let mut window = Settings::load_from(&file);
        let mut baseline = window.clone();
        window.keep_versions = None;
        let blocked = dir.join(format!("settings.{}.tmp", std::process::id()));
        fs::create_dir(&blocked).unwrap();
        assert!(window.save_changes_in(dir, &mut baseline).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), initial);
        fs::remove_dir(blocked).unwrap();
        Settings::edit_in(dir, |saved| {
            saved.while_playing = WhilePlaying::Minimize;
            Ok(true)
        })
        .unwrap();

        window.save_changes_in(dir, &mut baseline).unwrap();

        let saved = Settings::load_from(&file);
        assert_eq!(saved.keep_versions, None);
        assert_eq!(saved.while_playing, WhilePlaying::Minimize);
    }

    #[test]
    fn the_router_port_switch_is_off_until_turned_on_and_kept_when_saved() {
        assert!(!Settings::parse("{}").router_port);
        assert!(!Settings::parse("not json").router_port);
        let on = Settings::parse(r#"{"router_port": true, "keep_versions": 3}"#);
        assert!(on.router_port);
        // A mistyped switch is off, and loses no other setting.
        let bad = Settings::parse(r#"{"router_port": "yes", "keep_versions": 3}"#);
        assert!(!bad.router_port);
        assert_eq!(bad.keep_versions, Some(3));
        let saved = serde_json::to_value(&on).unwrap();
        assert_eq!(saved["router_port"], true);
        assert_eq!(saved["keep_versions"], 3);
        // Off is the default, and nothing is written for it.
        assert!(serde_json::to_value(Settings::default())
            .unwrap()
            .get("router_port")
            .is_none());
    }

    fn with_consents(allowed: bool, consents: &[(&str, &str)]) -> Settings {
        let mut native_mod_consents: std::collections::BTreeMap<
            String,
            std::collections::BTreeSet<String>,
        > = std::collections::BTreeMap::new();
        for (id, digest) in consents {
            native_mod_consents
                .entry(id.to_string())
                .or_default()
                .insert(digest.to_string());
        }
        Settings {
            native_mods_allowed_at: allowed.then_some(1),
            native_mod_consents,
            ..Settings::default()
        }
    }

    /// One mistyped field loses only itself: the rest of the settings (and the good
    /// consent entries) survive to the next save.
    #[test]
    fn mistyped_fields_drop_alone() {
        let s = Settings::parse(
            r##"{"game_args":"--x","proxy":42,"keep_versions":"many","ping_off":"no",
                "partner_seen_secs":-3,"minecraft_dir":7,
                "native_mod_consents":{"maps":["aaa"],"hud":"bbb"},"theme":"nord"}"##,
        );
        assert_eq!(s.game_args, "--x");
        assert_eq!(s.proxy, None);
        assert_eq!(s.keep_versions, None);
        assert!(!s.ping_off);
        assert_eq!(s.partner_seen_secs, 0);
        assert_eq!(s.minecraft_dir, None);
        assert_eq!(s.theme.as_deref(), Some("nord"));
        assert_eq!(s.native_mod_consents.len(), 1);
        assert!(s.native_mod_consents["maps"].contains("aaa"));
        // A mistyped migration flag counts as migrated, never as not-yet-migrated.
        let s =
            Settings::parse(r##"{"native_mods_allowed_at":1,"native_consents_migrated":"true"}"##);
        assert!(s.native_consents_migrated);
        assert_eq!(s.native_mods_allowed_at, Some(1));
    }

    #[test]
    fn package_toggles_keep_each_explicitly_allowed_digest() {
        let mut settings = with_consents(true, &[("maps", "aaa"), ("hud", "bbb")]);
        settings.record_consents(&[("maps".into(), "ccc".into())]);
        assert!(settings.native_mod_consented("maps", "aaa"));
        assert!(settings.native_mod_consented("maps", "ccc"));
        assert!(settings.native_mod_consented("hud", "bbb"));
        assert!(!settings.native_mod_consented("sneaky", "ccc"));
        assert!(!settings.native_mod_consented("maps", "changed"));
    }

    /// Legacy detection is by presence, not by value: a `following` written as `null`
    /// (however the key is spelled) is a new-style file and adopts nothing, while a
    /// missing one is judged against what is installed.
    #[test]
    fn legacy_detection_counts_null_and_escaped_following_as_present() {
        let tag = "nightly-2026-10-01";
        let (s, legacy) = Settings::from_saved(r#"{"selected": "nightly-2026-10-01"}"#, || {
            vec![tag.to_string()]
        });
        assert!(legacy);
        assert_eq!(s.following.as_deref(), Some(tag));
        for text in [
            r#"{"selected": "nightly-2026-10-01", "following": null}"#,
            r#"{"selected": "nightly-2026-10-01", "\u0066ollowing": null}"#,
            r#"{"selected": "nightly-2026-10-01", "following": "nightly-2026-10-01"}"#,
        ] {
            let (s, legacy) = Settings::from_saved(text, || vec![tag.to_string()]);
            assert!(!legacy, "{text}");
            assert_eq!(
                s.following.is_some(),
                text.contains("\"nightly-2026-10-01\"}"),
                "{text}"
            );
        }
        for text in ["[]", "[1, 2]", "123", "\"x\"", "{", ""] {
            assert!(
                !Settings::from_saved(text, || vec![tag.to_string()]).1,
                "{text}"
            );
        }
    }

    #[test]
    fn old_global_permission_never_approves_an_installed_group() {
        let mut settings = with_consents(true, &[]);
        assert!(crate::native_status::migrate_native_consents(&mut settings));
        assert!(settings.native_mod_consents.is_empty());
        assert!(!crate::native_status::migrate_native_consents(
            &mut settings
        ));
        let key = "!native-v1:installed:test".to_owned();
        settings.record_consents(&[(key.clone(), "aaa".into()), (key.clone(), "bbb".into())]);
        assert!(!settings.native_mod_consented(&key, "aaa"));
        assert!(settings.native_mod_consented(&key, "bbb"));
    }

    /// A file this launcher wrote reads straight in and settles as the tolerant path
    /// settled it; a duplicate key, which the direct read rejects, still falls back to
    /// that path and keeps the last value.
    #[test]
    fn well_formed_settings_round_trip_and_duplicates_fall_back() {
        let mut settings = with_consents(true, &[("maps", "aaa"), ("hud", "bbb")]);
        settings.appearance = Appearance::Light;
        settings
            .theme_accents
            .insert("horizon".to_string(), crate::themes::Accent::TEAL);
        let text = serde_json::to_string(&settings).unwrap();
        let parsed = Settings::parse(&text);
        assert_eq!(parsed.appearance, Appearance::Dark);
        assert_eq!(
            parsed.theme.as_deref(),
            Some(crate::themes::TAIGA.id),
            "a light appearance still settles onto Taiga"
        );
        assert_eq!(parsed.native_mod_consents, settings.native_mod_consents);
        assert_eq!(parsed.theme_accents, settings.theme_accents);
        let dup = Settings::parse(r#"{"game_args": "--first", "game_args": "--second"}"#);
        assert_eq!(dup.game_args, "--second");
    }

    /// `save` renames its temporary file over `settings.json`: the renamed file, proxy
    /// credentials included, must be owner-only on Unix, not just the temporary. Re-executes
    /// itself with a scratch data folder, as the other env-driven tests do, because `save`
    /// resolves the folder from the environment.
    #[cfg(unix)]
    #[test]
    fn saved_settings_json_is_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        const HERE: &str = "backend::settings::tests::saved_settings_json_is_owner_only_on_unix";
        let Some(_root) = std::env::var_os("HORIZON_TEST_SETTINGS_OWNER_ONLY") else {
            let root = tempfile::tempdir().unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", HERE])
                .env("HORIZON_TEST_SETTINGS_OWNER_ONLY", root.path())
                .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout} {}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let settings = Settings {
            proxy: Some("http://user:pass@127.0.0.1:7890".into()),
            ..Settings::default()
        };
        settings.save().unwrap();
        let path = crate::backend::data_dir().join("settings.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0,
            "{}",
            path.display()
        );
    }

    #[test]
    fn show_outdated_versions_defaults_off_and_drops_malformed_values() {
        assert!(!Settings::default().show_outdated_versions);
        assert!(!Settings::parse("{}").show_outdated_versions);
        assert!(Settings::parse(r#"{"show_outdated_versions": true}"#).show_outdated_versions);
        assert!(!Settings::parse(r#"{"show_outdated_versions": false}"#).show_outdated_versions);
        let parsed =
            Settings::parse(r#"{"show_outdated_versions": "yes", "install_new_versions": false}"#);
        assert!(!parsed.show_outdated_versions);
        assert!(!parsed.auto_install());
    }
}
