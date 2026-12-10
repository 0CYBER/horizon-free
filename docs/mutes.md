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

It works once installed, with no setup; `config/chat_guard.toml` changes or turns off any check. Its mutes and
temporary bans are the `punishments` mod's when that is installed, else a temporary ban in
`banned-players.json`. Until `chat_guard` is installed and running the server warns at each start that nothing is
filtered; `enabled = false` under `[chat_filter]` silences that, and turns off the word list `text_allowed` answers
from.
It reads chat through the `server_chat` hook: a `server_chat` listener of another mod that hears cancelled lines
(`receive_cancelled`) can let a line `chat_guard` refused through again, as any cancel hook allows.

`[chat_filter]` in `server.toml` keeps one job: its word list (the built-in slur list, or `words_file`) answers
mods that ask `text_allowed`, such as a nickname mod built for an older SDK. It no longer filters chat, signs,
books or anvil names, and `logs/chat-filter.log` is no longer written; `enabled = false` turns the list off. The
list stays until the mod API has a filter query that `chat_guard` answers.
