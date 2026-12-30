# For server owners: `server.properties` to `server.toml`

You run a vanilla server today and edit `server.properties`. With `horizon-server` you edit one file,
`server.toml`, instead. Before every start the server writes `server.properties` from it, so the game reads
exactly what a vanilla server reads. This page maps one to the other. The full guide is
[hosting.md](hosting.md); the design is [server.md](server.md), section 4.

## Moving over

Run `horizon-server init` in your server folder, or `horizon-server import server.properties`. It reads the
file with vanilla's own parser:

- keys that have a field below go into their section of `server.toml`;
- any other key that differs from vanilla's default goes into `[properties]`;
- keys left at their defaults are dropped, so the file stays short;
- `init` keeps your original as `server.properties.imported`; `import` leaves the file it read where it is.

The world folder, `ops.json`, `whitelist.json`, the ban lists and `usercache.json` keep vanilla's names and
formats, so going back to a vanilla server works too.

## Keys that have a field

| `server.properties` | `server.toml` | Default |
|---|---|---|
| `motd` | `[server] motd` | `"A Minecraft Server"` |
| `server-port` | `[server] port` | `25565` |
| `server-ip` | `[server] bind` | `""` (every address) |
| `max-players` | `[server] max_players` | `20` |
| `online-mode` | `[server] online_mode` | `true` |
| `white-list` | `[server] whitelist` | `true` |
| `enforce-whitelist` | `[server] enforce_whitelist` | `false` |
| `view-distance` | `[server] view_distance` | `10` |
| `simulation-distance` | `[server] simulation_distance` | `10` |
| `horizon-max-view-distance` | `[server] max_view_distance` | `0` (off) |
| `horizon-admin-feedback-to-ops` | `[server] admin_feedback_to_ops` | `true` |
| `horizon-accept-older-clients` | `[server] accept_older_clients` | `false` |
| `level-name` | `[world] name` | `"world"` |
| `level-seed` | `[world] seed` | `""` (random on first start) |
| `gamemode` | `[world] game_mode` | `"survival"` |
| `difficulty` | `[world] difficulty` | `"easy"` |
| `hardcore` | `[world] hardcore` | `false` |

Two details differ from vanilla's file: `white-list` becomes `whitelist`, and a seed may be a number or any
text (vanilla hashes text), written as a string. The three `horizon-` keys are Horizon's own: vanilla has no
such keys, and the server writes them into `server.properties` for the game.

## Every other key

Put any other vanilla key under `[properties]`, spelled as vanilla spells it:

```toml
[properties]
spawn-protection = 16
resource-pack = "https://example.com/pack.zip"
```

A key that has a field above is an error under `[properties]`; set it in its section.

## Settings that are not in `server.properties`

These belong to `horizon-server`, not to the game:

| `server.toml` | Meaning |
|---|---|
| `[engine] path`, `resources`, `restart_on_crash` | Which game program and prepared files to run, and whether to restart it after a crash. |
| `[launch] before`, `wrapper`, `after`, `env` | Your own commands around the game ([hosting.md](hosting.md#your-own-start-commands-launch)). |
| `[backups] path`, `every`, `keep`, `replaced_keep` | Where backups and replaced worlds go (`"backups"` beside the server by default, or an absolute path on another drive), automatic backups (`"6h"`, `"0"` turns them off), how many to keep, and how many `replaced-<time>/` worlds to keep (`0` keeps all). |
| `[updates] keep` | Other releases kept besides the one in use and the one rollback goes to. |
| `[panel] bind`, `allow_public` | The web panel's address (`""` turns it off); `allow_public` is legacy and ignored — the panel (plain HTTP) never listens beyond loopback/tailnet. |

`horizon-server --backups-path DIR` or `HORIZON_BACKUPS_PATH` overrides `[backups] path` for one run (the
flag wins); the server started by `horizon-server start` inherits it. For a service, set `[backups] path` in
`server.toml`.

## What to know when you switch

- **Edit `server.toml`, not `server.properties`.** The latter is rewritten at every start.
- **Mistakes stop the start.** Unknown keys and values vanilla would refuse are errors, not ignored.
- **In-game changes survive.** When the game changes a setting itself (`/whitelist on`), the supervisor copies
  it back into `server.toml` after the game stops, and keeps your comments and order.
- **Changes apply at the next restart.** `horizon-server config set KEY=VALUE` edits the file without opening
  it; on a running server it applies the difficulty, the default game mode, the whitelist switch, `motd`,
  `max_players`, `view_distance`, `simulation_distance` and the `[backups]` and `[updates]` settings at once,
  and says which settings wait for the next start. There is no full live reload yet.

