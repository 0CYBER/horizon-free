# Survival multiplayer (SMP): the official server's mod

The official Horizon server runs an organised survival game: a currency players earn in game, a server market and an
auction house, safe player-to-player trades, games of chance with that currency, and spawn, homes, warps, teleport
requests, land claims and rules.

**None of it is in Horizon.** The server people download stays a plain server, like vanilla's server jar: no SMP
command, no SMP setting in `server.toml`, nothing in the release build. The SMP is a native server mod, `smp`, in
[horizon-rust/horizon-mods](https://github.com/horizon-rust/horizon-mods) (`native/smp/`), which a server builds into
its engine. Staff tools, chat filtering, punishments and permissions are separate server mods beside it
([server mods](hosting.md#server-mods)).

**Its README is the reference:** every command, the permission nodes, the files in `world/horizon-smp/`, the
settings in `config.json` and each version's changes are there. This page keeps what holds across versions.

## Players install nothing

Everything works with a stock Horizon client: no mod, no resource pack, nothing on the player's side. The SMP speaks
only what vanilla's protocol already carries and the Horizon client already renders:

- chat commands with completions (the server's command tree), and chat lines;
- menus the server opens with vanilla menu types (chest menus) and fills with ordinary items as buttons and displays;
  the server rules every click, the client only shows them;
- vanilla sounds, titles, the action bar, boss bars, the scoreboard sidebar and the Tab list.

## How it is built

`smp` is a mod on Horizon's mod API (`#[mod_api::horizon_mod]`), like any native mod
([native mods](native-mods.md)): it uses the server hooks for commands, players, inventories, menus, the sidebar,
chunk tickets and protection, and never the game's private code. Its rules (`src/rules/smp_*.rs`) are plain Rust
with their own tests and no game types; `glue.rs` and the other `*_glue.rs` files connect them to the hooks.

A server builds it into an engine with the [native server export](hosting.md#native-server-export) and points
`[engine] path` at it; the rest of the server is unchanged.

## Staff and permissions

Each staff action is a permission node (`smp.eco`, `smp.ledger`, `smp.switch`, `smp.setspawn`, `smp.warp.manage`,
`smp.claims.override`, `smp.nick.others`...). With the server's own handler, operators of level 3 hold them. With
the `permissions` mod selected as the handler, roles grant them (its default admin role holds `smp.*`).

`/vanish`, `/invsee`, `/endersee`, `/report`, `/reports` and the last-position lookup moved to `staff_tools` in
SMP 0.38.0; staff-tools copies their old files from `world/horizon-smp/` at its first start.

## Data

Everything is in the world's folder, `world/horizon-smp/`, so a backup of the world carries it; a world without that
folder is untouched until the mod first runs on it. `economy.json` is written whole to a temporary file, flushed
and renamed over the old one, at most once a tick and when the world closes, so a crash leaves the old file or the
new one. `audit.log` gets one JSON line per coin movement before the change; `/ledger` reads it.

## Mojang's rules

The currency is earned in game only (the market, trades, playing). Rules that no setting changes:

- **in-game currency only**: games of chance take and pay only the SMP's currency, within limits the owner sets;
- **never bought with real money**: no store, rank or perk sells the currency, a stake or a ticket;
- **never cashed out**: nothing turns the currency or winnings into money or anything outside the game;
- **no paid random items**: nothing random (crates, keys, loot boxes) is sold, for money or for the currency bought
  with money.

Games of chance are off in the mod by default (`gambling.enabled: false`, and the casino also needs
`casino.enabled`): a server that builds the mod turns them on itself. The official server has them on (Ludovic's
decision, 2026-10-30). Operators' corrections (`/eco`) are logged like every other transaction.
