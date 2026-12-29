# Agent control API

How a program drives a running game: an AI agent through MCP, a script through `horizon-ctl`, a test through the
control socket. Design and inventory: [agent-control.md](../agent-control.md); for players:
[playhorizon.dev/docs/agents](https://playhorizon.dev/docs/agents).

## Overview

The game listens on a local control socket (a Unix socket, or localhost TCP with a token on Windows), takes one
command per text line and answers one JSON line. `horizon-ctl` wraps it: it starts the game, sends commands and
serves the same commands as MCP tools. The launcher's MCP server offers them too, as `game_<tool>`.

| | Count |
| --- | --- |
| `horizon-ctl` commands | 122, in 8 groups (session, observe, move and look, act, screens and chat, multiplayer, world and cheats, scripting and benchmarks) |
| MCP tools | 109 (13 commands are CLI only) |
| Destructive commands (need `--confirm`) | 3 |
| Command names the game's socket answers | about 160, test hooks included (`horizon-ctl help --game`) |

## Guide

1. Build `horizon-ctl` (`cargo build --profile fast -p horizon-ctl --bin horizon-ctl`), then
   `horizon-ctl --socket $PWD/ctl.sock launch --world W --creative --wait --resources <prepared files>`.
2. `horizon-ctl --socket … state`, `keys`, `turn`, `command`, `screenshot`, `quit`.
3. For an agent: `horizon-ctl mcp`, or the launcher's `horizon-launcher mcp` with `agent-config` to connect a client
   ([launcher-commands.md](../launcher-commands.md)).

## Audio capture

`audio` records Horizon's own final game mix — after spatialization, distance attenuation, muffle and the
limiter — never a microphone or another application, so an agent can align sound with captured video.
Capture is explicit only; nothing starts it by itself.

- `audio status` — the listener's position, yaw and pitch; `live` and `output` (`device`, `sample_rate`,
  `channels`, `sample_format`, or `null` with no stream); and `capture`, the active or last capture (below).
- `audio record start PATH` — create a new WAV at `PATH` (the rest of the line, spaces included).
  An existing path is never overwritten. Only the primary player can start a capture. A live output
  stream is required; there is none on a dedicated server, with `HORIZON_NO_AUDIO`, or without the
  `audio` feature.
- `audio record stop` — stop accepting samples and reply once the WAV is finalized, without blocking
  game ticks. A failed take replies with `ok: false`, an `error`, and its final counters. Stop the
  take before quitting if you need confirmation that the WAV is complete.
- `audio record status` — query the current or last take. A failed take is reported with `failed`
  and `capture_error`, not as a failed query. Both status forms work during a video export.

The file is a standard WAV: 32-bit little-endian float PCM (`fmt` audio format 3) at the output's actual
sample rate and channel count. Capture state includes `active`, `finalizing`, `failed`, and `error`
(called `capture_error` in the flat record-status reply). The snapshot reports `path`, `sample_rate`,
`channels`, `frames_written`, `frames_pushed`, `bytes_written`, `started_stream_frame`,
`ended_stream_frame`, `started_unix_ms`, `started_tick`, and `duration_seconds`. The exclusive
`ended_stream_frame` is the end of the accepted input; on failure the WAV may contain only a
prefix (`frames_written / sample_rate` seconds). It is null until finalization completes. The
primary output's mix already includes sounds from shared players.

Limitations: a real output stream is required (no stream, no capture). If the writer falls behind its
bounded ring, if the output device is lost, or if the output is reopened or its format changes, the capture
ends as `failed` with its error and the frames written so far. The writer tries to finalize a readable
prefix even after a partial write, and recording never continues in another format. A capture also fails at the WAV RIFF
size limit (the most data a 44-byte header can size), finalizing the frames that fit. From `horizon-ctl`: `audio status`,
`audio record start take.wav`, `audio record stop`.

## Reference

[horizon-ctl-commands.md](../horizon-ctl-commands.md), generated from the command table in
`crates/horizon-ctl/src/commands.rs`: every command, its MCP tool and its arguments.

## Examples

- `tools/agent_control_e2e.py`: starts a game and drives it end to end through `horizon-ctl` and MCP.
- `tools/lan_e2e.py`: two games over LAN, both driven through their sockets.

## Stability

Preview ([stability.md](stability.md)). The commands in `horizon-ctl`'s table and their MCP tool names are what the
API offers; the other commands the game's socket answers are test hooks and experimental.

## Not there yet

- **Reply schemas.** Each command's reply described in the table (fields, types, units), so the reference documents
  replies as well as arguments and MCP tools declare an output schema.
  `hello`, `observe` and `status` are described (the reference's "Replies" section; MCP `outputSchema` with `structuredContent`);
  the other groups follow one at a time.
- **Events as a stream.** `events --since` polls today; a subscription that pushes events as they happen.
- **Test hooks apart.** The hooks only harnesses use move under their own prefix, out of the agent's tool list.
- **Compatibility tests.** A transcript per protocol version: commands and the reply keys each must keep.

## Changelog

- 0.1.5 adds [isolated agent sessions](../agent-sessions.md), capability and mod reporting in session
  hello replies, selectable observations, viewport resizing, UI frame guards, input cancellation
  events, capture provenance and an explicit count of events lost to ring eviction.
- 0.1.4 adds optional `--roll` and `--fov` values to `camera pose` and `camera path add`, `camera path play`
  and `camera path clear` for view-only spline camera paths.
- 0.1.3 adds the `audio` command group (`audio status`, `audio record start|stop|status`), capturing the
  final output mix to a float WAV for video alignment, and the `audio` feature in `hello`.
- 0.1.2 adds `camera pose`, `camera off` and `camera status` for a view-only rendered camera that does
  not move the player.
- 0.1.1 adds the `export` command group for fixed-clock offscreen export and the `export` completion event.
- 0.1.0: the first numbered line. `hello` answers `protocol`, `release` (the game's version, which MCP `serverInfo`
  carries too) and `features` (the command groups the game serves). Before it the command table and the generated
  reference were the contract.
- `horizon-ctl --api 0.1` (a tool change, the protocol stays 0.1.0): calls `hello` before the first command and refuses a
  game on another line or one without `hello` (exit status 5, `kind: "api"`). `0.1` takes 0.1.x; a full version must
  match exactly.
