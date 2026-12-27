# Horizon SMP Anticheat Moderator Guide

This guide explains how to triage `/anticheat` alerts and cases quickly without punishing legitimate players.

## What you see by default
With the default settings only `combat` and `ground` alert you and open cases: `/anticheat cases` lists those two. Every other check logs only (`mode = "log_only"`): its flags are in `logs/anticheat.log` and count in `/anticheat top`, but they never alert and never open a case. For those checks, start with `/anticheat top` and look the player up in the log. An owner who wants cases for a check sets `mode = "flag_only"` in its table ([anticheat.md](anticheat.md#check-modes)).

## Golden Rules for Moderators
1. **Never ban off a single low-confidence or single-signal flag.** Wait for corroborated cases (`high` / `critical` severity or multiple independent checks).
2. **Check the hover / `/anticheat case <id>` context first:**
   - Look at `Ping`, `Jitter`, and `Server tick` (`MSPT > 40ms` indicates server lag).
   - Read `Why:` and `Ruled out:` to see whether knockback, TPS, or ping were already ruled out.
3. **Use `/anticheat spectate <id>`** before issuing manual bans on borderline movement/combat cases.
4. **Always label reviewed cases** with `/anticheat label <id> <cheat|legit|unsure> [note]` so calibration metrics stay accurate.

## Command Reference
- `/anticheat status` — Check enabled state, budget skips, jitter skips, active case count, and the export (off, on or failing) with the number of events it lost.
- `/anticheat alerts on|off` — Toggle chat alerts for your own session.
- `/anticheat top` — The players with the most flags in the last 15 minutes, each with their checks and highest level; `/anticheat top <minutes>` looks back up to 60. Labels are not here but in `/anticheat history`.
- `/anticheat cases [check]` — Priority-sorted list of cases (highest severity & confidence first).
- `/anticheat case <id>` — Full case breakdown (`Why`, what the check measured, `Ruled out`, `Data`, ping/jitter/MSPT, location); `/anticheat case <id> samples` lists the moves before the flag.
- `/anticheat history <player>` — Session/historical profile for a player (VL resets on disconnect, review history stays bounded).
- `/anticheat spectate <id>` — Switches you to spectator mode and teleports to the flag location. When something keeps you in your old mode, it says so and does not move you.
- `/anticheat label <id> <cheat|legit|unsure> [note]` — Records your verdict into the case store and, when it is on, the hash-chained JSONL export. The answer warns you when the export is failing. Cases and labels last until the server stops; only the export keeps them.

## Per-Check Triage Guide
- **`timer`:**
  - *Legit causes:* VPN route changes, sudden Wi-Fi stall recovery exceeding 1.3s.
  - *Cheat indicators:* Repeated flags every 10s with low jitter and normal server tick (<25ms).
- **`ground`:**
  - *Legit causes:* Ghost blocks from rapid mining/placing, standing on edge of boats/shulkers.
  - *Cheat indicators:* Repeated `claims the ground in the air` or `on a fluid` while moving across open air/water.
- **`prediction` / `blatant`:**
  - *Legit causes:* Unmodeled piston contraptions, extreme elytra/riptide edge cases, high packet loss.
  - *Cheat indicators:* Consistent horizontal/vertical offset with `Ruled out: ... TPS normal` and low ping.
- **`combat` / `reach` / `rotation` / `autoclicker` / `criticals`:**
  - *Legit causes:* `reach` alone on a fast-retreating target with >200ms ping; `autoclicker` on a mouse or a finger rhythm steadier than about 8 % from click to click (rare, and never for one short burst: it judges ten seconds).
  - *Cheat indicators:* Multiple independent combat signals (`reach` + `rotation` snap + `combat` no-swing) in the same case.
- **`world_interaction` / `inventory`:**
  - *Legit causes:* Haste II + Efficiency V instant mining; lag-coalesced block breaks.
  - *Cheat indicators:* `Nuker` (3+ survival breaks in 1 client tick) or sprinting on between container clicks.

## Manual Real-Client Verification Checklist
The following scenarios require a live graphical client (`horizon-client`) for final sign-off on SMP:
- [ ] Sprint-jumping on packed ice, soul sand, honey blocks, slime blocks, and cobwebs (`prediction` = 0 flags).
- [ ] Swimming in water, bubble columns, and launching with Riptide III trident (`prediction` / `ground` = 0 flags).
- [ ] Elytra flight + firework boosting + landing (`prediction` / `blatant` = 0 flags).
- [ ] PvP with knockback, bow/crossbow, and high-CPS jitter clicking (`combat` / `reach` / `autoclicker` = 0 flags).
- [ ] `/anticheat spectate <id>` teleporting smoothly in spectator mode in-game.
