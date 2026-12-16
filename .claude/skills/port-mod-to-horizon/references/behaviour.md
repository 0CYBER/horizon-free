# Finding out what the mod does

## Contents
- Evidence, strongest first
- What to write in a row
- Checklists by kind of feature
- Observing the Java mod

## Evidence, strongest first

| Tag | Means | Can the row be `done`? |
|---|---|---|
| `observed:` | Seen or measured in the Java game, with how | yes |
| `data:` | Read from a data, asset, lang or generated config file; name the file | yes |
| `docs:` | The mod's page, wiki or changelog says so; link it | yes |
| `author:` | The author or an issue reply said so; link it | yes |
| `vanilla:` | Plain Minecraft behaviour the mod relies on | yes |
| `assumed:` | Nobody checked; write the value chosen and why | no, at most `adapted` |

Two sources that disagree: the newest observation wins, and the row says so. Check which version a page describes;
changelogs often overturn the description above them.

## What to write in a row

Trigger, condition, effect and numbers, so that someone who never saw the mod could test it.

- Weak: "campfires heal players"
- Good: "every 40 ticks, a player within 8 blocks of a lit campfire gets Regeneration I for 5 s"

If the page gives the effect but no numbers, that is two rows: the effect (`docs:`) and the numbers (`assumed:`), so the
known part can be finished while the unknown part stays visible.

## Checklists by kind of feature

Ask these of each feature. They are what ports usually miss.

**Any rule**: which side runs it; creative and spectator; other dimensions; what turns it off; what happens with several
sources at once; whether other mods or tags can extend it.

**Blocks**: states and defaults; placement and rotation; waterlogging; shape and collision; hardness, tool and drops,
with silk touch; light; redstone and comparator; pistons; fire; what breaking it loses.

**Items**: stack size; durability; enchantments; cooldown; use on block, entity and air; dispenser; tooltip.

**Machines and menus**: slots and what each accepts; shift-click; hoppers on each side; energy and fluid rates;
progress after reload; two players in one menu; breaking it mid-work.

**Entities**: spawn rules; attributes; goals and their order; drops; taming and breeding; save and reload; despawn.

**World generation**: where, how often, at what heights; effect on existing worlds.

**Client**: which screen; key and its default; conflicts; GUI scale; narration; what a server may forbid.

**Config and commands**: file name and format; defaults; invalid values; reload; permission level.

**Data for others**: tags, recipe types, data folders and mod ids that packs or other mods already use.

## Observing the Java mod

Best is the mod running in its own Minecraft version, with nothing else installed. The person can do this, or you can,
once they have agreed to the downloads and accepted Minecraft's EULA themselves.

1. Use a flat creative world, with mobs, weather and daylight stopped.
2. Change one thing at a time, and test both sides of a limit: at 7, 8 and 9 blocks, at 39 and 41 ticks.
3. Read values rather than judging by eye: `/data get entity @s active_effects`, `/data get block`, F3.
4. For a chance, count at least 100 tries and record the count, not only the percentage.
5. Run it once to generate the config: defaults and comments there are `data:` evidence.

Horizon's repository has tools that export and compare block, item, recipe, loot and tag facts between a Java server and
a port. Look for "oracle" in its `docs/modpacks.md` before building your own.

When you can't run it, hand the person a short list of questions they can answer in one sitting, with the exact steps.
