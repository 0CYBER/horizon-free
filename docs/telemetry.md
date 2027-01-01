# Opt-in data collection

Performance statistics, crash reports, bug reports and benchmark uploads are off by default. The launcher asks once and keeps four separate switches in Settings. The game and launcher share those choices through `crates/horizon-telemetry`.

Two separate features are on by default in the official game.

- The anonymous ["I'm playing" ping](#the-im-playing-ping) behind the launcher's "N playing now": it holds nothing about the player. It is on until the player turns it off, with its own switch next to the four.
- The cosmetics service's *Show me as Horizon* (Extras › Cosmetics, on by default): a signed-in account tells the cosmetics service, at start and then every hour, that it plays Horizon, so other Horizon players see the Horizon mark beside its name. The service reports it for 3 hours, and anyone can ask it whether an account played Horizon in that window. Turning the setting off makes the service forget the account at once. It is not part of telemetry and the switches above don't cover it: see [cosmetics.md](cosmetics.md).

Turning off *Show me as Horizon* stops publishing your presence. To stop new lookups of other players’ UUIDs, switch off *Horizon logos* (on by default) and set *Other players’ cosmetics* to *Hidden*. If it already shows *Hidden*, cycle back to it to save that choice. Without an explicit choice, owning a cosmetic changes the default to *Shown*. Requests already in the queue can still finish or retry.

## Consent

`telemetry/consent.json` in the game folder (`HORIZON_HOME`, else `horizon` in the platform data folder):

```json
{ "version": 2, "answered": 1792060800, "choices": { "performance": true, "crashes": true, "bugs": false, "benchmarks": false }, "install_id": "3f2c…" }
```

- `version` is the consent version the player answered (`CONSENT_VERSION`). It goes up when what is collected changes. The launcher then asks again, and until the player answers nothing new is kept or sent.
- `answered` is when they answered, in seconds since 1970 (UTC).
- `install_id` is 128 random bits, made the first time the player says yes to anything. It ties their items together so they can be deleted, and nothing else. "Delete my data" takes the ID out of use before asking the server to delete everything under it. After confirmation, the launcher clears waiting items and saves a fresh ID if any switch is on.
- If the first request fails, the launcher tries to restore the previous ID and choices. If deletion is interrupted or a local write fails after the request, the ID stays inactive as `pending_delete`. Changing switches still saves your choices. Use "Delete my data" again to finish deletion before uploads resume. A failed retry leaves the ID inactive. If the server refuses a retry for an older install without a registered proof (403), Horizon cannot send another batch under that ID to register it. The old rows must expire before deletion can be confirmed. Retry after the retention period (180 days by default).

The four report types require consent at both steps.

- `outbox::push` keeps an item only if its kind is allowed.
- `upload::flush` reads the consent again before sending and deletes any waiting item whose kind the player has turned off since, so with everything off it never opens a connection. It looks again before each batch, and "Delete my data" and a batch never run at once (`telemetry/upload.lock`), so no batch is sent under a deleted ID. Saving a choice uses the same lock. A batch that timed out here can still reach the server after a deletion.

`crates/horizon-telemetry/tests/consent_gating.rs` checks this against a local mock server that counts connections.

## What is sent

Every item has `day` (days since 1970, UTC: no finer time), `source` (`launcher` or `game`), `version` (the release), `kind` and `data`.

| Kind | Switch | `data` | Largest | A day |
|---|---|---|---|---|
| `perf` | performance | `system`, `settings` (render and simulation distance, max FPS, vsync, fullscreen, graphics mode), `seconds` played, `frames` and `ticks` summaries, `peak_ram_mb`, `to_title_ms`, `to_world_ms`, `slow_frames` | 4 KiB | 12 |
| `crash` | crash reports | `system`, `error`, `stack` (one frame a line), `thread`, the graphics and settings details, all scrubbed. No log, no world, no server | 32 KiB | 5 |
| `bug` | bug reports | `system`, the player's `text` (up to 4000 characters), and the `log` only if they add it after reading it | 80 KiB | 5 |
| `benchmark` | benchmark uploads | the benchmark report as `docs/benchmark-report.md` defines it, as it is, with its own schema field | 128 KiB | 10 |

`system` describes the machine, with what can explain its performance. A field the OS doesn't give is empty or 0:

| Field | What | Example |
|---|---|---|
| `os`, `os_version`, `arch` | the OS, its version, the CPU architecture | `linux`, `Fedora Linux 43`, `x86_64` |
| `cpu`, `threads`, `cores` | the CPU's brand name (on Windows the registry's; its family and model, `PROCESSOR_IDENTIFIER`, only where the registry has none), its threads and physical cores | `13th Gen Intel(R) Core(TM) i7-13700KF`, 24, 16 |
| `cpu_base_mhz`, `cpu_boost_mhz` | base and boost clock, where the OS gives them (not on Apple silicon) | 3400, 5400 |
| `ram_gb` | installed memory, rounded to the GiB | 32 |
| `gpu`, `gpu_vendor`, `gpu_kind` | the GPU the game draws with, its maker, `integrated` or `discrete` | `NVIDIA GeForce RTX 4080`, `nvidia`, `discrete` |
| `vram_mb` | a discrete GPU's own memory, rounded up to 256 MiB | 16384 |
| `driver`, `backend` | the driver version and the graphics API (`Vulkan`, `Metal`, `Dx12`) | `580.95.05`, `Vulkan` |
| `storage` | the drive under the game folder: `nvme`, `ssd` or `hdd` | `nvme` |
| `display` | the screen the window opened on: `width`, `height` (physical pixels), `refresh_hz`, `scale` | 2560, 1440, 165, 1.0 |
| `power`, `form` | on mains or battery (`ac`, `battery`), `laptop` or `desktop` | `ac`, `desktop` |

The launcher's own items (bug reports sent from it) have no GPU or screen: only the game knows them. The memory given to the game is not a setting in Horizon (no Java heap): `peak_ram_mb` is what it used. Benchmark reports carry the same facts in their `hardware` (`docs/benchmark-report.md`).

`power` is the machine as it was when the game started, and it stays that for the whole session: a laptop that unplugs keeps `ac`, because the field says what the session started on, not what it runs on now. The live state is the game's own channel (`horizon_system::power`), which reads the OS at 1 Hz on a thread of its own and never in the frame loop: the client's log line for each change and the graphics page's warning ([graphics.md](graphics.md)) read it, and nothing is collected or sent from it.

No serial number, host name, user name, MAC address or path is read. Settings → Data collection → "View what would be sent" and `horizon-launcher data show` print every field as it would leave this machine.

A summary (`frames`, `ticks`) is the count, the 50th, 95th and 99th percentile and the maximum in milliseconds (to the tenth), and 14 bucket counts: under 4 ms, 4–6, 6–8, 8–10, 10–12, 12–14, 14–16.7, 16.7–20, 20–25, 25–33.3, 33.3–50, 50–100, 100–250, and 250 ms and more. Raw frame times never leave: `Timings` records them in tenths of a millisecond (20 KB however long the session) and only its summary is kept. A perf item is under 1 KiB.

`slow_frames` says what froze: the frames of 250 ms or more while playing, counted by the step of the frame they spent most of their time in. A step is a span of the render thread (`spans.rs`), named in the code and the same in every game of a release: the slowest outer span, then the span inside it that took at least half of it, as a path (`renderer/r_uploads`, `tick/tick_mobs`; empty when no step was timed). Each entry has the step, its frame count, the longest of those frames and the longest the step took. At most 16 entries; later steps count under `other`. With performance statistics on, the render thread times its steps (wall time only, two clock reads a span); with them off it times nothing. Most sessions have no slow frame and send no `slow_frames`.

Never sent: account names or UUIDs, world names, server or LAN addresses, chat, file paths with the user's name, IP addresses. `scrub::Scrubber` replaces the user folder in paths (`/Users/<user>/…`, `C:\Users\<user>\…`), the user name, e-mail and IP addresses and UUIDs. It also replaces the terms the caller passes (the world's name, the server's address, account names). The server does not store the sender's IP address.

## Storage and sending

- `telemetry/outbox/` holds one JSON file per item, `<day>-<kind>-<random>.json`. It never holds more than 200 items or 2 MiB, and the oldest go first. `kept.json` counts today's items per kind against the caps above.
- The launcher sends the outbox when it starts and when it closes. Only one launcher at a time reads the queue for upload and updates the daily batch count and retry time (`telemetry/flush.lock`). Items go as one JSON batch (`{"schema":1,"install_id":…,"items":[…]}`, up to 64 items and 1 MiB), compressed with zstd: `POST /v1/batch` with `Content-Encoding: zstd`. A day's perf summaries are under 2 KB on the wire.
- After a failure the launcher waits a minute, doubling up to a day, and sends at most 8 batches a day. A batch the server refuses with a 4xx (not 429) is dropped.
- The server is `https://telemetry.playhorizon.dev` (`DEFAULT_ENDPOINT`), on Horizon's own server, behind Cloudflare. `HORIZON_TELEMETRY_URL` names another one (a local server); `HORIZON_TELEMETRY_URL=off` sends nothing at all, no ping either. Tests, CI and the benchmark and test harnesses set `off`.
- What is sent still depends on the switches: with the four switches off, the telemetry outbox stays empty and the player-count ping follows its own switch. With the ping's switch off too, no telemetry leaves from the next game start on.
- `SCHEMA` versions the format. New optional fields keep it. A field that changes meaning or goes bumps it, and the server keeps reading the older ones.

## The "I'm playing" ping

Ludovic decided on 2026-10-22 to count every player by default and to tell them. The ping has its own switch (`Settings::ping_off`), on until the player turns it off: on the launcher's first-run welcome, in its data question, where "Turn everything off" covers the ping too, and in Settings → Data collection. With it off, the launcher starts the game with `HORIZON_NO_HEARTBEAT` and the game sends no ping; a game that is already running keeps pinging until it closes. Players who answered the question before the ping existed see the same text once on the Play page.

While the game runs (not a dedicated server, a benchmark or a run that quits by itself), a thread of its own (`crates/horizon-heartbeat`, which the official executable plugs into the game) sends `POST /v1/live` once a minute. It also sends one at once when a world is opened to or closed from LAN or friends:

```json
{ "session": "9b1c…", "version": "v2026.10.22", "platform": "macos", "lan": false }
```

- `session` is 128 random bits made when the game starts. It is kept only in the game's memory and is not the install ID, so two sessions of one player can't be linked.
- `version` is the release, `platform` is `linux`, `macos`, `windows` or `other`, and `lan` says whether a LAN or play-with-friends world is open.
- Nothing else: no account, install ID, world, server, settings or hardware. The server checks each field (`live::Ping::check`) and refuses anything more.

The server keeps sessions in memory only, never on disk, and never with the sender's address. A session counts while its last ping is under 2 minutes old. `GET /v1/live` gives the exact count; versions past the 12 most played are summed under `other`:

```json
{ "playing": 1243, "lan": 87, "versions": { "v2026.10.22": 1102, "other": 141 }, "platforms": { "linux": 301, "macos": 238, "windows": 704 } }
```

Once a minute the server writes down only those totals (playing, LAN, per platform; no session, version or address) for the history at [playhorizon.dev/stats](https://playhorizon.dev/stats): every minute for 7 days, then per hour (average and peak) for 90 days, then per day (average and peak) for good. `GET /v1/live/history?range=24h|7d|30d|all` serves it (`&series=official`: the official server's count instead, below):

```json
{ "source": "players", "range": "24h", "step": 300, "from": 1793404800, "to": 1793491260,
  "series": [[1793404800, 41.2, 44], [1793405100, 43.0, 47]],
  "peak": { "playing": 1243, "at": 1793480400 }, "all_time": { "playing": 1243, "at": 1793480400 },
  "latest": { "playing": 1190, "at": 1793491200 },
  "platforms": { "linux": 290.5, "macos": 230.1, "windows": 690.4 } }
```

`series` holds `[start, average, peak]` per point (5 minutes for 24h, an hour for 7d, 3 hours for 30d, a day for all; UTC Unix seconds), `peak` the range's highest minute, `all_time` the highest ever, `latest` the newest minute, `platforms` the range's average per platform.

The server also asks the official server (`horizon_telemetry::server_status::OFFICIAL_STATUS_ADDRESS`, its address with the port its SRV record gives, or `HORIZON_TELEMETRY_OFFICIAL_SERVER`) for its player count every minute, with the server-list status ping every client sends to show a server in its Multiplayer list, and keeps it the same way (`series=official`, playing only; a minute it didn't answer stays empty). Its TPS and MSPT come later, once its admin API is reachable from outside the machine.

The launcher reads the count from `https://players.playhorizon.dev/v1/live` when it opens and every minute after, whatever the switches say: it only downloads the number and sends nothing about the player (the server sees the request's IP address, as with any web page: it keeps it in memory for an hour at most to limit requests, and never writes it down). That address serves the count and nothing else; it is the same server under another name, so that reading the count isn't mistaken for telemetry. The launcher shows "N playing now" on the Play page, exact, with thousands separators; clicking it opens playhorizon.dev/stats. Beside it, "M on the official SMP" is the official server's own count, from the same status ping the launcher sends once a minute (3-second timeout, nothing shown when it doesn't answer); clicking it opens the Servers page. It shows nothing when the server can't be reached. `HORIZON_TELEMETRY_URL=off` turns both off; `HORIZON_NO_HEARTBEAT=1` keeps a single automated run out of the count.

## Bug reports from the game

The planned in-game report screen will replace the pause menu's external link; its server side is already in place.
Until the screen ships, the official game's Report Bugs button and the Horizon entry's Issues button in Mods open the
[web report form](https://playhorizon.dev/docs/troubleshooting#report). The plain game keeps vanilla's link.

The planned screen is not data collection: nothing is kept on the machine or sent in the background, and no switch
above covers it. The player picks "Something works wrong" or "Performance", writes a sentence, sees the whole issue
as it will be posted, and clicking Send is the consent for that one report.

The game fills in the technical part itself, scrubbed as the rest of this page says (`scrub::Scrubber`): no
account, UUID, install ID, server address, world name or coordinates. `POST /v1/report` on the telemetry server
takes it and opens a public issue in horizon-rust/horizon:

| Field | Needed | What |
|---|---|---|
| `category` | yes | `bug` or `performance` |
| `title` | yes | 5 to 120 characters; the game writes it, the player may change it |
| `happened` | for a bug (10 to 500) | the player's sentence; optional for performance |
| `expected` | no | up to 500 |
| `area` | no | a bug's area label: `blocks`, `mobs`, `rendering`, `audio`, `ui`, `multiplayer`, `saves`, `worldgen`, `chunks`, `commands` |
| `version` | yes | the build, as the log's first line names it |
| `outdated` | no | the newer build the game knew of: the report is still taken and says so |
| `name` | no | a Discord name to ask, up to 64 |
| `system` | yes | 1 to 60 `[label, value]` rows: the machine, its GPUs and driver, the screen, power |
| `settings` | no | up to 40 `[label, value]` rows |
| `context` | no | up to 30 lines: what happened in the last seconds |
| `measurement` | for performance (10 to 6000) | the measurement's summary, as text |
| `likely` | no | up to 10 lines: what most likely explains it |
| `capture` | no | the measurement's link on `playhorizon.dev/perf/c/` |
| `log` | no | the end of the log, up to 40,000 characters, without chat |

The issue gets `from-game`, plus `bug` and the area, or `perf`. The server prevents player text from triggering mentions,
cross-references or HTML. It puts the log and measurement in code blocks and trims the start of the log
if the issue would exceed GitHub's size limit. The server takes 20 a day from
everyone (`HORIZON_TELEMETRY_GAME_REPORTS_PER_DAY`), with a limit of 20 an hour and 3 a day from one
address (`HORIZON_TELEMETRY_REPORTS_PER_ADDRESS_PER_DAY`), and the same report twice in a day gets the first one's issue. It keeps the report's text for 90 days and
never the sender's address. The answer is the issue's link, which the game shows; the player gets no GitHub
notifications.

## Server

- `POST /v1/batch`
- `DELETE /v1/installs/<install_id>`: deletes everything sent under that ID, given the install's delete secret as `Authorization: Bearer <secret>`. The secret is generated with the install ID at consent and kept only in `telemetry/consent.json` on the player's machine; batches carry only its SHA-256 (`delete_hash`), which is what the server stores. Knowing an install ID alone no longer deletes anything once a hash is registered. The exception is an install whose rows arrived before batches carried a hash and so has none registered yet: the first hash any batch registers for it sticks, so someone who knows that ID can register a hash of their own choosing with one crafted batch and then delete the install's earlier rows with the matching secret (and, by registering first, block the owner's own deletion). This lasts only until the owner's next post-fix batch registers its hash or the rows expire with the rest; from then on, a valid deletion removes those earlier rows too.
- `GET /v1/aggregate`: the anonymous totals the website's results page reads. Its `breakdowns` split the play sessions of the period by hardware class (below), each class with its installs, sessions, hours and mean p50 and p99 frame times. Its `slow_frames` list what froze, per release and step: the slow frames, the sessions and installs that had one, and the longest frame and step, for steps at least as many installs had as the groups need.
- `GET /v1/benchmarks/summary`: players' benchmark uploads grouped by GPU, CPU, render distance and game for playhorizon.dev/benchmarks. A group shows only with at least 3 different installs, and only its medians and counts: no install ID, day, OS version, driver, exact memory or screen. Uploads are never published one by one. Each group's `breakdowns` count its installs per hardware class.
- `GET /v1/export/benchmarks` and `GET /v1/export/hardware`: for the maintainers' performance work only, behind a bearer token the public cannot use (404 while the server has none). The raw benchmark reports and the play sessions per machine description, including CPU threads and physical cores, with no minimum group size. Nothing identifying: no install ID, and only what a player already agreed to send (this page's lists).
- `POST /v1/live` and `GET /v1/live`: the "I'm playing" ping and the live count.
- `GET /v1/live/history?range=24h|7d|30d|all&series=players|official`: the live count, or the official server's, over time (above).
- `POST /v1/report`: a bug report from the game, opened as a GitHub issue ([above](#bug-reports-from-the-game)).

Public output never holds a raw hardware value, only these classes (`src/classes.rs`, the same in the website's `scripts/benchmarks.mjs`, horizon-rust/horizon-site), and a class is published only with at least 3 different installs:

| Breakdown | Classes |
|---|---|
| `ram` | 4 GB or less, 8 GB, 16 GB, 32 GB, 64 GB or more |
| `vram` | shared (integrated GPU), 2 GB or less, 4, 6, 8, 12, 16 GB, more than 16 GB |
| `storage` | nvme, ssd, hdd |
| `os` | linux, macos, windows |
| `gpu_kind` | integrated, discrete |

The driver, OS version, clocks, screen and power are kept raw for the 180 days of retention, to explain a slow group, and never published.

`crates/horizon-telemetry-server` is the server, at `https://telemetry.playhorizon.dev` on Horizon's own server (one SQLite file on its disk). Its [README](../crates/horizon-telemetry-server/README.md) covers storage (about 190 bytes per play session), retention (180 days of raw rows, anonymous daily totals kept), rate limits and hosting.
