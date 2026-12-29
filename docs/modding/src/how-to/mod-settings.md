# Config files and settings

A mod keeps its options in one of two ways:

| | Config files | Settings |
| --- | --- | --- |
| Lives in | The game's `config/` folder (on a server, `serverconfig/` per world) | `horizon-mods/.horizon-mod-data/<mod id>/`, one file per key |
| Edited by | The player, in a text editor | The player, on the mod's page in **Options > Mods** |
| You declare it with | `Hooks::register_configs` | `Registrar::register_setting` |
| You read it in | `config_loading` and `config_reloading` | `Host::setting` and the typed `setting_*` reads |
| NeoForge counterpart | `ModContainer.registerConfig`, `ModConfigEvent` | `ModConfigSpec` entries on the config screen |

## Config files

Config files sit in the game's shared `config/` folder, beside `options.txt` (beside `server.properties` on a
dedicated server), as Fabric and NeoForge mods' do. Your mod picks its own names: a folder `config/<mod id>/`, or
files `config/<mod id>.<ext>` and `config/<mod id>-<rest>`.

1. In `register_configs`, push each file with its kind (`Client`, `Common` or `Server`) and the default text to
   write when the file is missing. Push all of them every time: each game reads only its own kinds.
2. The game reads each file and calls `config_loading` with the mod id, the file and its text, which your mod
   parses (TOML by convention). Every mod hears every config, so check the mod id.
3. When the file changes on disk, `config_reloading` brings the new text. The game checks modification times once a
   second; a save with the same text, a removed file or an unreadable one fires nothing and keeps the last text.
4. A `Server` config is per world: it loads before `server_about_to_start` from the world's `serverconfig/`, and
   `config_unloading` drops it after `server_stopping`. `Client` and `Common` configs load once and stay until the
   game quits.

These hooks run in the Config [load phase](../concepts/load-phases.md): settings reads and config files are
available, world handles and transactions are not. A file outside `config/`, or one already registered, is
skipped. You register only your own configs: one naming another mod's id is dropped, as is a change to a config
another mod pushed. The game reads and writes your config files as the `ConfigFiles` service below does: a symbolic
link on the path, or a file over 4 MiB, is not read.

For files the hooks don't manage, `Host::config_files()` gives your mod its own files in `config/`. Paths retain
the ownership spelling above, such as `<mod id>/extra.toml`. The service is bound to the mod whose hook or Part
is running; you cannot reach another mod's files.

## Bulk data

Keep map tiles, waypoints, seeds and exports out of settings and config files:

- `Host::data_files()` is available on both sides, rooted at `<game directory>/horizon-mod-data/<mod id>/`.
  A client-only mod can key its own subfolders by server or save and dimension.
- `ServerHost::world_data_files()` is server-only, rooted at `<world>/horizon-mod-data/<mod id>/`.
  Its contents are copied, deleted and backed up with the save. Without a current world it refuses calls with
  `ConfigFileError::NoWorld`; a client has no world-folder service.

Both use the same `ConfigFiles`, `ConfigPath`, `ConfigEntry` and `ConfigFileError` types as config files, on native
and wasm. Bulk paths are relative to your implicit mod root: `tiles/overworld/0.bin`, not
`<mod id>/tiles/overworld/0.bin`. The game never scans bulk data as settings or config.

`read`, `write` and `stat` operate on checked `/`-separated paths; traversal (`..`), backslashes and symbolic links
in mod-chosen paths are refused. An operator may link the game's configured `config/` directory itself;
the service opens that directory once and applies the same checks and quotas inside it.
Writes replace the whole file atomically, never exposing partial contents. Horizon's own per-file
limits are `DATA_FILE_MAX` (64 MiB) for both bulk areas and `CONFIG_FILE_MAX` (4 MiB) for config files.
Oversized files and unavailable operations return typed errors, rather than partially writing.

Walk a folder with `list(&folder, after, limit)`: start with `after = None`, then pass the last returned entry's
name as the exclusive cursor. Names are lexicographically ordered; each page has at most `limit` entries.
`limit` must be between 1 and `CONFIG_LIST_MAX` (1024), or the call returns `ConfigFileError::InvalidPage`.
Use `ConfigPath::root()` to list your own root, and stop when a page is empty.

### Storage quotas

`write` also checks the total storage that belongs to the calling mod. The current limits are:

| Scope | Total file bytes | Entries |
| --- | ---: | ---: |
| Owned files in the game's shared `config/` | 32 MiB | 4,096 |
| `Host::data_files()` in this game directory | 1 GiB | 4,096 |
| `ServerHost::world_data_files()` in each world | 1 GiB | 4,096 |

The config allowance is for text and small state; the larger bulk allowances are for tiles and
exports. The entry limit also bounds filesystem metadata, even for empty files. Quotas are
separate for each mod ID, not pooled between mods or worlds. Each owned file and directory
counts as one entry, including the directory named for the mod and leftover temporary files
hidden by `list`. The shared storage directories themselves do not count. File sizes are
logical byte lengths, not disk blocks; atomic replacement still needs space for a temporary copy.

A write is admitted only if the resulting totals fit both quotas. Replacing a file charges the
difference in size, and creating one also charges any missing parent directories. Over-quota
writes return `ConfigFileError::TooLarge`, leave the old file intact, and create no directories.
Files already on disk count toward the next write, even those saved in an earlier game
session. They are not deleted: `read`, `stat`, and `list` keep their existing behavior, including
the individual file limit for `read`. If the scope is already too full, shrink a file enough
to fit or move unneeded files out of the scope while the game is stopped. Horizon refuses a
write rather than guessing if it cannot check usage. For example, it returns `ConfigFileError::Io`
if the shared `config/` directory has more than 65,536 immediate entries or the write would add
an entry beyond that limit.

These quotas apply to writes through the file services. They do not change registered config
loading (including `serverconfig/`) or the separate settings service.

## Settings

Register each setting from `Hooks::register` with `Registrar::register_setting(SettingSpec { … })`: a key
(`a-z`, `0-9`, `_`, `-` and `.`, each dotted segment non-empty: no leading or trailing dot, no empty segment), translation keys for its label and tooltip, and its kind
with the default. A leaf key cannot also be the dotted prefix of another of your keys (`render` plus `render.fog` is refused). A setting the spec check refuses, or a key you registered already, comes back as the error.
Settings are client settings and appear on your mod's page in **Options > Mods**, opened from its **Config**
button. To group settings under a heading on that page, call
`Registrar::categorize_setting(key, category)` after registering the key, with the heading's translation key
as the category; settings sharing a category draw under one heading, and a key your mod never registered, or
an empty category, is refused. To show a setting only when an earlier setting holds a particular value, call
`Registrar::show_setting_when_choice(key, when_key, when_value)` after registering both settings: `when_key`
must be registered earlier than `key` by the same mod (preventing forward references and cycles), and
`when_value` must fit `when_key`'s kind and bounds. Hidden settings omit only their UI rows (and any category
heading whose rows are all hidden); their saved values stay intact on disk and remain readable by the mod.

For more than a handful of settings, `SettingSpecBuilder` declares them as nested groups and builds the flat
specs above, so key, label, tooltip, and category prefixes are written once:

```rust
fn register_settings(registrar: &mut dyn Registrar) -> Result<(), Box<dyn std::error::Error>> {
    let mut builder = SettingSpecBuilder::new("mymod");
    builder.group("render", |builder| {
        builder.group("fog", |builder| {
            builder.toggle("enabled", true);
            builder.color("color", 0xC0D8FF);
        });
        builder.range("distance", 2.0, 32.0, 1.0, 12.0);
    });
    builder.range("zoom_speed", 0.5, 4.0, 0.5, 1.0);
    for built in builder.build() {
        let key = built.spec.key.clone();
        registrar.register_setting(built.spec)?;
        if let Some(category) = built.category {
            registrar.categorize_setting(&key, &category)?;
        }
    }
    Ok(())
}

// In Hooks::register, which returns (), handle the error locally:
if let Err(error) = register_settings(registrar) {
    log::warn!("settings not registered: {error}");
}
```

A leaf's key is its group path (`render.fog.enabled`), its label defaults to `mymod.setting.render.fog.enabled`
and its tooltip to that label with `.tooltip` appended, and its category is the outermost group
(`mymod.setting.render`); a top-level leaf has no category. A leaf call returns a handle whose `label`, `tooltip`,
and `no_tooltip` override the derived keys verbatim. The builder refuses nothing itself: duplicates, a group and a
leaf with the same name, and keys past the length cap come back from `register_setting` exactly as hand-written
specs do, and builder output mixes freely with hand-written specs.

Text comes in two kinds. `SettingSpec::text(key, label, default, max_len)` is one line in a text field, and
`SettingSpec::text_list(key, label, default, max_len)` is up to 64 lines (64 KiB together), drawn as rows the player adds and
removes. `max_len` is the longest line, 1 to 1024 UTF-16 units; a line holds no control character. Read them
with `setting_text` and `setting_text_list`. `setting_changed` fires on every edit, so a mod may see a value
while the player is still typing it. `host.setting` and `host.set_setting` see the text as it is kept: a text
as itself, a list as one entry per line, each ending in a line break. A kept value that doesn't fit reads as
the default.

- Read a setting with `host.setting(mod_id, key)` or a typed read. Typed reads are cached per data folder and key.
- `host.set_setting(mod_id, key, value)` keeps a value. A successful write updates the cache; a failed one leaves
  it. This write does not fire `setting_changed`.
- When the player edits a setting, the value is kept first, then `setting_changed` tells your mod alone.

A mod reads and writes only its own settings: another mod's id, or a key its owner never registered, reads
`None` and writes nothing.

The settings folder is settings only, not bulk storage: ordinary files there are read as setting keys and
subfolders or unsafe entries still warn during snapshots. Use the bulk services above instead; their files are
not included in settings snapshots.

### Find a missing setting

Select your mod in **Options > Mods**. Its details show which definition the game skipped and why, even
when no setting made it onto the Config page. These messages count toward the first 16 loading warnings
for this mod. The game log also records the mod ID, the warning key and its arguments. The rest of the mod
can still load. Handle the `Result` from `register_setting` if your mod needs to respond to the error.

`cargo horizon-mod check` doesn't run `Hooks::register`. To catch invalid bounds, steps or defaults
before launching the game, use the same definition in your registration code and a Rust test.

```rust
fn speed() -> mod_api::SettingSpec {
    mod_api::SettingSpec::range("speed", "example.speed", 0.0, 1.0, 0.1, 0.5)
}

#[test]
fn speed_has_valid_bounds() {
    speed().check().unwrap();
}
```

`SettingSpec::check` validates one definition. The registrar also checks for duplicate keys and
conflicts between a setting and a group, such as `render` and `render.fog`.
