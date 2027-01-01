# Mutes and temporary bans

Horizon has no mutes and no `/tempban`: vanilla has neither, and on a dedicated server they come from the
`punishments` server mod in [horizon-mods](https://github.com/horizon-rust/horizon-mods), a native mod built
into the server ([native server export](hosting.md#native-server-export)). LAN worlds and single player have
neither.

## Data from the built-in commands

Horizon used to have `/mute`, `/tempmute`, `/mutelist`, `/unmute`, `/tempban` and `/tempbanlist`. What they
wrote stays in the server folder for `punishments` to import:

- `chat-filter-mutes.json`, beside `server.properties`: the mutes. Nobody in it is muted until the mod has
  imported it. The mod renames the file only after a successful import, so a failed one leaves it in place.
- `banned-players.json`: temporary bans are ordinary vanilla entries with `expires` set. They still keep their
  players out and end on time without the mod, `banlist` shows them and `pardon` lifts them.

The server warns at each start while the mutes file holds a mute that hasn't ended or can't be read, whether the
mod is installed or not, and while temporary bans are still running and the mod isn't installed.

## Server mods

A server mod can ban a player for a time with `player_ban_until`, which writes such an entry under the mod's
id. The event stream (`GET /api/v1/events`) gets a `ban` event with `reason`, `by` and `until`.

## Filtering chat

Horizon filters no text itself. The `chat_guard` server mod (`native/chat-guard` in
[horizon-mods](https://github.com/horizon-rust/horizon-mods)), a native mod built into the server
([native server export](hosting.md#native-server-export)), filters:

- slurs and your own word lists in chat, message commands (`/msg`, `/tell`, `/w`, `/me`, `/say`, `/teammsg`,
  `/tm`), signs, books and their titles, anvil names and player names;
- spam (rate and repeats), advertising, capitals and a newcomer's first lines in chat and message commands.

Use `config/chat_guard.toml` to configure the checks. Chat Guard uses the `punishments` mod for mutes and
temporary bans when installed. Otherwise it can issue a temporary ban through `banned-players.json`.
It reads chat through the `server_chat` hook. Another listener that receives cancelled lines
(`receive_cancelled`) can let a refused line through again.

### Upgrading a server with `[chat_filter]`

Keep the section in `server.toml`. Horizon uses its built-in list or your `words_file` to answer
`text_allowed` queries from mods. This lookup leaves the old mutes file and log alone. The server still
validates the old settings and warns at startup if Chat Guard is missing.

On startup and reload, [Chat Guard](https://github.com/horizon-rust/horizon-mods/tree/main/native/chat-guard)
also inherits settings from that section, including the word list, mute and ban thresholds, and log path.
Explicit settings in `config/chat_guard.toml` take precedence. Check the console for what carried over.

**If you set `enabled = false` in `[chat_filter]`** to silence the startup warning, that also disables the
`text_allowed` word list and can disable Chat Guard. Set `enabled = true` in `config/chat_guard.toml`
to keep chat moderation on while leaving the legacy list off.
