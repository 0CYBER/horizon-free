# Mutes

A dedicated server can mute players: a muted player's chat and message commands (`/msg`, `/tell`, `/w`,
`/me`, `/say`, `/teammsg`, `/tm`) reach nobody, and they read in red how long the mute lasts and why. Vanilla
has no mutes. LAN worlds and single player have none.

## The commands

Operators of level 3 (`/ban`'s level) run them; the console takes the same words without the slash. They are
in the command tree of operators of level 3 and above, so their clients complete them; other players don't see
them.

- `/mute <player> [duration] [reason]`: muted until `/unmute`, or for the duration when the word after the name
  is one (`/mute Steve 1h spam`).
- `/tempmute <player> <duration> [reason]`: muted for a duration such as `30s`, `10m`, `2h`, `1d` or `1w`.
- `/mutelist`: every mute in force, with who muted, how long is left and why.
- `/unmute <player>`: lifts it.

A player who is online is told at once. The player may be offline if the server has seen them.

## The file

Mutes are kept in `chat-filter-mutes.json` beside `server.properties` and survive a restart (the name is from
the built-in filter that first wrote it):

```json
{"mutes": [{"uuid": "…", "name": "Steve", "until": 1795000000000, "by": "Alex", "reason": "spam"}]}
```

`until` is in milliseconds since 1970, `null` for until `/unmute`. `by` is the operator's name or `Server` (the
console).

If the file can't be read (not valid JSON, say), the server starts with no mutes: it logs a warning, renames the
file to `chat-filter-mutes.json.broken` so the next mute doesn't write over it, and you can repair it and put it
back. An entry whose `uuid` isn't a uuid is dropped at load with a warning, and the next save leaves it out of
the file.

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
