# Server API

What a host, a panel or a bot can do with a Horizon server: the `horizon-server` commands, `server.toml` and the
control API. How to host: [hosting.md](../hosting.md); the design: [server.md](../server.md).

## Overview

`horizon-server` sets up a server folder, runs the game as a dedicated server under a supervisor (restarts on a crash,
backups on a schedule, updates with a rollback), and lets other programs manage it through a local HTTP API with a
token. The web panel uses that API, and so can a moderation bot: players, kick, ban and pardon (by name or
address), op and deop, the whitelist, and metrics as Prometheus text.

| | Count |
| --- | --- |
| Commands | 38 (`init`, `run`, `start`, `stop`, `restart`, `status`, `cmd`, `report`, `logs`, `console`, `backup`, `backups`, `restore`, `convert`, `service`, `panel`, `update`, `rollback`, `permissions review`, `permissions allow\|deny`, `permissions revoke`, `permissions delegate`, `permissions withdraw`, `config`, `config set`, `import`, `import-resources`, `mcp`, `op`, `deop`, `whitelist`, `players`, `kick`, `ban`, `pardon`, `ban-ip`, `pardon-ip`, `version`) |
| `server.toml` keys | 40 in 9 sections, plus `[properties]` for any other vanilla key |
| Control API endpoints | 32 under `/api/v1` |

## Guide

1. `horizon-server init` in an empty folder, then `horizon-server start` ([hosting.md](../hosting.md)).
2. From a script: `horizon-server status --json`, `horizon-server cmd say hi`, `horizon-server backup`. By hand:
   `horizon-server console` attaches to the running server (live log, status header, command line).
   When the game is stopped, the supervisor and API remain available: `POST /api/v1/start` (or
   `horizon-server start`) starts it again.
   From an AI agent: `horizon-server --dir /srv/minecraft mcp` is an MCP server on stdio with a tool per endpoint
   (`players`, `ban`, `events`, `set_config`...); add it to the agent's MCP servers, run as the server's user.
3. From a program: read `.horizon/api.json` (address and token), then `GET /api/v1/status` with
   `Authorization: Bearer <token>`. A program that runs elsewhere or keeps its settings (a Discord bot) uses a
   fixed address and token: `[api] bind` and `[api] token` in `server.toml` ([hosting.md](../hosting.md#a-bot-or-a-tool-of-your-own)).
4. Moderate: `horizon-server players`, `horizon-server ban NAME [REASON]`, or `POST /api/v1/players/ban`. An
   action runs vanilla's console command on the running game, so it kicks, logs and saves `banned-players.json`
   exactly as an operator's `/ban` does; the CLI also edits the vanilla list directly while stopped. The reply
   says whether anything `changed` and has the console's lines.
5. Monitor: point Prometheus (or any scraper that sends a bearer token) at `GET /api/v1/metrics/prometheus`.
6. Watch: `GET /api/v1/events` with `Accept: text/event-stream` streams what happens as server-sent events: every
   log line (`log`), the supervisor's `phase`, and the game's typed `join`, `leave`, `kick`, `chat` and `death`
   events with the player's name and UUID (`?types=chat,death` picks some). `Last-Event-ID` (or `?since=N`)
   resumes after a reconnection, and the header wins when both are sent (the numbers start over when `horizon-server` restarts: one above the newest
   gets everything kept); without `Accept: text/event-stream` it answers the events after `since` as JSON.
7. A tool written for vanilla: turn on vanilla's management protocol (`management-server-enabled = true` in
   `[properties]`, [hosting.md](../hosting.md#tools-written-for-vanillas-management-protocol)); it answers as vanilla
   26.4.1's does, and `rpc.discover` describes it.
8. A tool that speaks RCON (a hosting panel, a Discord bridge): turn on `enable-rcon` with a password in
   `[properties]` ([hosting.md](../hosting.md#tools-that-speak-rcon)); a command runs as one typed in the console.
9. A tool that reads the GS4 query (a server list, a status page): turn on `enable-query` in `[properties]`
   ([hosting.md](../hosting.md#tools-that-read-the-query)); it answers the MOTD, the version and the players over UDP.

## Reference

[server-reference.md](server-reference.md), generated from `horizon-server`'s source: the help text, every
`server.toml` key with its default and the `server.properties` key it writes, and every endpoint.

## Examples

```sh
token=$(jq -r .token .horizon/api.json); address=$(jq -r .address .horizon/api.json)
curl -s -H "Authorization: Bearer $token" "http://$address/api/v1/status"
curl -s -H "Authorization: Bearer $token" -d '{"line": "list"}' "http://$address/api/v1/command"
curl -s -H "Authorization: Bearer $token" "http://$address/api/v1/players"
curl -s -H "Authorization: Bearer $token" -d '{"name": "Steve", "reason": "griefing"}' "http://$address/api/v1/players/ban"
# {"changed":true,"output":["Banned Steve: griefing"]}
curl -s -H "Authorization: Bearer $token" "http://$address/api/v1/metrics/prometheus"
curl -sN -H "Authorization: Bearer $token" -H "Accept: text/event-stream" "http://$address/api/v1/events?types=join,chat,death"
# id: 41
# event: chat
# data: {"id":41,"type":"chat","name":"Steve","uuid":"...","message":"hi","time":1793451234567}
curl -s -H "Authorization: Bearer $token" -X PATCH -d '{"changes": {"world.difficulty": "hard"}}' "http://$address/api/v1/config"
# {"applied":["world.difficulty"],"restart":[],"running":true,"saved":["world.difficulty"]}
curl -s -H "Authorization: Bearer $token" -o world.zip "http://$address/api/v1/backups/download?name=2026-10-31T12-00-00Z-manual.zip"
```

With `[api] tls = true`, the listener speaks HTTPS only (plain HTTP gets no reply), so use `https://` and
verify the certificate. `[api] bind` takes an IP address and a port, not a hostname. `.horizon/api.json`
reports the bound address, so a wildcard bind such as `0.0.0.0:8131` or `[::]:8131` shows up there
unchanged. The generated certificate names `localhost`, `127.0.0.1` and `::1`, plus the explicit IP in
`[api] bind` (never the wildcards). For a local call on a wildcard bind, use `127.0.0.1` or `[::1]` with the
same port; for a remote call, bind the reachable IP and dial that IP in the URL. The generated certificate is
written on the first start only: changing `[api] bind` later keeps the existing certificate, so remove
`.horizon/api-keystore.p12` and `.horizon/api-keystore-password` to regenerate it, or configure
`api.tls_keystore`. A certificate signed by your own CA works with `--cacert ca.pem`;
for the generated self-signed certificate, export it from `.horizon/api-keystore.p12` (alias `horizon`,
password in `.horizon/api-keystore-password`), compare its SHA-256 fingerprint with `fingerprint` in
`.horizon/api.json`, and pass the exported certificate to `--cacert`:

```sh
# Example: [api] bind = "0.0.0.0:8131", so api.json has "address": "0.0.0.0:8131".
keytool -exportcert -rfc -alias horizon -storetype PKCS12 -keystore .horizon/api-keystore.p12 \
  -storepass "$(cat .horizon/api-keystore-password)" > horizon.pem
curl -s --cacert horizon.pem -H "Authorization: Bearer $token" "https://127.0.0.1:8131/api/v1/status"
```

`horizon-server` CLI commands use the address, `tls` flag and `fingerprint` from `.horizon/api.json` automatically,
dialing loopback themselves when the address is a wildcard.

## Stability

Stable ([stability.md](stability.md)): the commands, `server.toml`'s keys and `/api/v1`. A new key or endpoint is an
addition; a change to one starts `/api/v2`, served beside `/api/v1`. The clean-break runtime mod
inventory contract below is an explicit exception: the old build-only reply is replaced, not kept as a second path.

## Runtime mod inventory

`GET /api/v1/mods` asks the running engine over its authenticated control connection for its canonical
`LoadedMods` package inventory. `mods` lists package ids and versions in inventory order, including
native code, wasm code and content packages installed in that inventory. This is the startup inventory,
not a new package rescan or a list inferred from resource namespaces.

```json
{
  "mods": [{"id": "example", "version": "1.0"}],
  "provenance": {
    "engine": {"found": true, "target": "server", "base": "v1", "horizon": "abc", "hooks": 326},
    "native": [{"id": "build_example", "version": "0.9", "sha256": "ff"}]
  }
}
```

`provenance` comes only from `native-mods.json` beside the **configured** game program; it does not
claim which mods the running process loaded. A missing build record has `engine.found: false`, null
build fields and an empty provenance `native` list. Build records never supply or replace `mods`.
A successful query with no installed packages returns `mods: []`. A stopped, unreachable or incompatible
engine (including one that cannot answer the inventory query) returns HTTP 409 with an `error`, not an
empty successful inventory or a build-record fallback.

Diverges from upstream: runtime inventory replaces the old top-level build-only `engine` and `native`
answer; those fields now live only under `provenance`.

## Not there yet

- **Mods on a dedicated server**: turn on and off, and their settings, once native mods can be built for the
  server ([content mods](../modding/src/how-to/content-mods.md), [native mods](../modding/src/how-to/native-mods/11-multiplayer.md)).
- **Compatibility tests**: golden replies for the remaining endpoint groups (the lifecycle replies are pinned),
  and a `server.toml` from each release line.
- **Vanilla's management protocol**: a kick's translatable message is sent as its key.

## Changelog

- `api::ROUTES` lists the endpoints; the reference is generated from it.
- `/api/v1`: status, metrics, logs, command, start, stop, restart, backups, restore, update, panel login.
- Commands: `players`, `kick`, `ban`, `pardon`, `ban-ip`, `pardon-ip`.
- `/api/v1` additions: `players`, `players/{kick,ban,pardon,ban-ip,pardon-ip,op,deop}`, `whitelist`,
  `whitelist/{add,remove}`, stopped-server list edits, `metrics/prometheus`, `GET`/`PATCH config`,
  `DELETE backups`, `GET backups/download`, `GET crash-reports` (the files in `crash-reports/`) and
  `GET crash-reports/read?name=` (one report's text; only names the list holds); `POST start` resumes a stopped supervisor;
  `server.toml` gets `[api]` (`bind`, `token`, `allow_public`); `GET events` (server-sent events, or JSON).
- The API compatibility suite pins the `/api/v1` status, metrics, logs, start, stop and restart replies.
- RCON (`enable-rcon`, `rcon.port`, `rcon.password`): vanilla's remote console, served by the supervisor.
- GS4 query (`enable-query`, `query.port`): vanilla's UDP query (handshake, basic and full stat), served by the
  supervisor.
- Vanilla's management protocol (`management-server-*`): the WebSocket, its authentication, `rpc.discover`,
  `players`, `players/kick`, `server/{status,save,stop,system_message}`, and the four lists' getters.
- Vanilla's management protocol's live settings (`serversettings/*`), including changes persisted to
  `server.properties` where vanilla persists them.
- Vanilla's management protocol's world-upgrade notifications, while a dedicated server upgrades an older world
  as it opens it: `world/upgrade_started`, `world/upgrade_progress` (`progress` from 0 to 1, at most once a
  second), `world/upgrade_finished` and `world/upgrade_failed` (a `reason` that names no server path).
- The management protocol's TLS (on by default, as in vanilla): a PKCS12 keystore, or a self-signed one generated
  in `.horizon/` when none is set.
- The management protocol's `allowlist/{add,remove,set,clear}` and `bans/{add,remove,set,clear}`.
- The management protocol's `ip_bans/{add,remove,set,clear}` and `operators/{add,remove,set,clear}`.
