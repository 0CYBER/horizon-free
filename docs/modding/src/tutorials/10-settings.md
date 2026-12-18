# Lesson 10: Settings and config files

A mod keeps its options in one of two ways, and the two suit different players:

| | Config files | Settings |
| --- | --- | --- |
| Lives in | The game's `config/` folder (on a server, `serverconfig/` per world) | `horizon-mods/.horizon-mod-data/<mod id>/`, one file per key |
| Edited by | The player, in a text editor | The player, on the mod's page in **Options > Mods** |
| You declare it with | `Hooks::register_configs` | `Registrar::register_setting` |
| You read it in | `config_loading` and `config_reloading` | `Host::setting` and the typed `setting_*` reads |
| NeoForge counterpart | `ModContainer.registerConfig`, `ModConfigEvent` | `ModConfigSpec` entries on the config screen |

## Settings: one key, one value, an in-game page

Register each setting from `Hooks::register` with `Registrar::register_setting(SettingSpec { … })`: a key
(`a-z`, `0-9`, `_`, `-` and `.`, not starting with `.`), translation keys for its label and tooltip, and its
kind with the default. Settings are client settings and appear on your mod's page in **Options > Mods**, opened
from its **Config** button. `categorize_setting` groups keys under a heading; `show_setting_when_choice` shows a
key only while an earlier setting holds a particular value.

- Read a setting with `host.setting(mod_id, key)` or a typed read. Typed reads are cached per data folder and
  key.
- `host.set_setting(mod_id, key, value)` keeps a value. When the player edits a setting, the value is kept
  first, then `setting_changed` tells your mod alone.
- A mod reads and writes only its own settings: another mod's id, or a key its owner never registered, reads
  `None` and writes nothing.

## Config files: whole files, hot reload

Config files sit in the game's shared `config/` folder, beside `options.txt`, as Fabric and NeoForge mods' do.
Your mod picks its own names: a folder `config/<mod id>/`, or files `config/<mod id>.<ext>` and
`config/<mod id>-<rest>`.

1. In `register_configs`, push each file with its kind (`Client`, `Common` or `Server`) and the default text to
   write when the file is missing. Push all of them every time: each game reads only its own kinds.
2. The game reads each file and calls `config_loading` with the mod id, the file and its text, which your mod
   parses (TOML by convention). Every mod hears every config, so check the mod id.
3. When the file changes on disk, `config_reloading` brings the new text. The game checks modification times
   once a second.
4. A `Server` config is per world: it loads from the world's `serverconfig/` before `server_about_to_start`,
   and `config_unloading` drops it after `server_stopping`. `Client` and `Common` configs load once and stay
   until the game quits.

These hooks run in the Config [load phase](../concepts/load-phases.md): settings reads and config files are
available, world handles and transactions are not.

## Bulk data goes elsewhere

Keep map tiles, waypoints, seeds and exports out of settings and config files:

- `Host::data_files()` is rooted at `<game directory>/horizon-mod-data/<mod id>/`, on both sides.
- `ServerHost::world_data_files()` is rooted at `<world>/horizon-mod-data/<mod id>/`; its contents are copied,
  deleted and backed up with the save.

Both use the same checked, quota-bound `ConfigFiles` service. The full rules are in
[Config files and settings](../how-to/mod-settings.md).

## Key ideas

- Settings are single values the player edits in the game; config files are whole files they edit on disk.
- Register settings in `register`, config files in `register_configs`.
- Bulk data lives under the mod's data folders, never in settings.

## Next

- [Lesson 11: Attachments: save data on the world](11-attachments.md) — your own per-object data.
- [Config files and settings](../how-to/mod-settings.md) — quotas, kinds and every rule.
