# Licences and publishing

This is a practical guide, not legal advice. The registry's current
[mod policy](https://github.com/horizon-rust/horizon-mods/blob/main/MOD-POLICY.md) decides; read it before submitting.

## Verdict

Find the licence in the jar, the mod's page and its repository. If they disagree, the author has to say which is right.

| The original says | Verdict |
|---|---|
| MIT, BSD, Apache-2.0, CC0, similar | Publishable, keeping its notices |
| LGPL, GPL, MPL | Publishable under compatible terms, with source; the port normally keeps the same licence |
| No derivatives, non-commercial | Don't publish; warn that even a private port may not be allowed |
| All Rights Reserved, custom, none found | Ask the author in writing, or make an independent mod that copies nothing: no code, textures, sounds, text or data. Say so when submitting |

Check assets on their own: open code with reserved art is common. Then the port ships without the art, or uses the
player's own jar as a passive asset source (`cargo horizon-mod use-jar`, or a `[[jar]]` table written by hand when the
tool doesn't know an old jar's metadata). A jar Modrinth has needs only its SHA-512; the launcher fetches it. Servers can't
read such a jar's `assets/`, so gameplay data kept there works only where a client runs.

Never include files from Minecraft itself, nor tables of game data copied from it.

## Credits

- `ported_from = { id, version, license, url }` at the top level of `horizon-mod.toml`.
- The original's licence text, unchanged, in the package.
- `NOTICE`: the original's name, authors, link and version, and what was taken from it, even if that is only ideas. Start
  from `assets/NOTICE`.
- Don't suggest that the original authors made or support the port. Bug reports go to the port.

## Publishing

1. `check_port.py . --release` passes, and the source is in a public repository.
2. The person attaches `<id>.hmod` to a release of that repository.
3. A pull request to [horizon-mods](https://github.com/horizon-rust/horizon-mods) adds `mods/<id>.toml`, following its
   current README. The page says what differs from the original.
4. If an agent helped, say so the way the project asks; see `AGENTS.md` in the repository you post to.

Anything that changes input or gives an advantage in multiplayer is off by default and carries a warning. Read the
policy's Cheats section for such mods.

## Reporting API gaps

Good gap reports help every later port. Search open issues first, then draft one titled `mod API: <what is missing>` with
the call or hook, what the mod does with it, and the NeoForge or Fabric counterpart. The person posts it, or tells you to.
