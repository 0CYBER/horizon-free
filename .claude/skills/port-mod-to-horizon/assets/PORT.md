# Port: <mod name>

- Original: <name, version, loader, Minecraft version, link>
- Licence: <code licence> / <asset licence> -> <publishable | private only | permission needed>
- Horizon pin: <40-character commit>
- Shape: <content | wasm | native | native route>
- Scope of this version: <one sentence>

## Behaviour

Evidence: `observed:` `data:` `docs:` `author:` `vanilla:` `assumed:`.
Status: `todo`, `coded` (written, nothing shows the game calls it), `done` (a test fires its hook, or it was played),
`adapted` (differs from the original, or may), `blocked` (Horizon lacks something), `dropped` (left out on purpose).
Proof: `rule:test_name`, `host:test_name`, `played:BUILD what was seen`. `done` needs `host:` or `played:`;
rows without `played:` are delivered as never seen in the game.

| ID | Behaviour | Evidence | Horizon home | Proof | Status |
|---|---|---|---|---|---|
| B1 | | | | | todo |

## Libraries

| Library | What this mod uses from it | Decision and reason |
|---|---|---|

## API gaps

| Rows | What is missing | Counterpart in NeoForge or Fabric | Request |
|---|---|---|---|

## Compatibility

Only builds that were checked.

| Build | `check` and `fits` | Tests | Played |
|---|---|---|---|

## Debt

| What | What goes wrong if nobody returns to it |
|---|---|
