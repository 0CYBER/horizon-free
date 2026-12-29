# Windowless agent sessions

Run a mod test while a player uses their desktop. Each session runs the Horizon client in
a separate process with its own settings, world and control endpoint. The controller owns
that process through the final save. Ordinary Play, `launch`, `--offscreen` and `--headless`
keep their existing launch paths.

| Mode | Use it for | What runs |
| --- | --- | --- |
| `rendered` (default) | Screens, HUD, shaders, input hooks, client resources and screenshots | The client renderer writes to a GPU texture without a game window, display surface or presentation loop. The default viewport is 1280 by 720 at a 30 FPS cap. |
| `logic` | Gameplay, commands, world state and save tests | The client ticks without a GPU or widget tree. It uses the same jar requirements as `--headless`. A request for a screenshot or a widget returns `unsupported`. |

Both modes use elapsed time and the usual game ticks. A low frame rate can affect responsiveness.
Check `status` and `stats` when testing performance. A rendered session still uses CPU, storage,
RAM and GPU time. Start one at a time. The supervisor limits worker pools and starts Windows
children at below-normal priority. Use logic mode to avoid GPU initialization altogether.
In rendered mode, graphics drivers may create hidden helper windows. Avoid competing with
other GPU workloads or measuring FPS in another game during a rendered test. Lower `--fps`,
`--width`, `--height` and `--render-distance` when responsiveness matters more than detail.

## Try a mod

Build the controller and a matching client. Use prepared Horizon resources for this checkout.
Keep the resources and game files private. See [native mod builds](native-mods.md) for an
executable with your own native code and [the command reference](horizon-ctl-commands.md)
for available actions.

```sh
cargo build --locked --profile fast -p horizon-ctl -p horizon-game -p horizon-agent-session-game
python tools/test_agent_session.py --bin-dir target/fast --resources <prepared> --scenario logic
python tools/test_agent_session.py --bin-dir target/fast --resources <prepared> --scenario content
python tools/test_agent_session.py --bin-dir target/fast --resources <prepared> --scenario rendered
python tools/test_agent_session_mod.py --bin-dir target/fast --resources <prepared>
```

Add `--backend dx12`, `--backend vulkan`, `--backend metal` or `--backend gl` to a
rendered test to force the backend and verify the renderer's report after each launch.
Both drivers accept `--fixture-game <path>` for a separately staged client containing
`agentprobe@1.0.0`. Use `--game` for the reference client in the logic and content tests.

For a quick check without game files, set `HORIZON_GPU_TESTS_REQUIRE_ADAPTER=1`
and `WGPU_BACKEND` to a single backend, then run
`cargo test --locked -p horizon-client-render --lib windowless_frame_round_trip -- --nocapture`.
Check the printed backend and device type. A CPU adapter tests software rendering only.
The test opens the windowless device, clears a texture and checks the screenshot bytes.

Use Python with Pillow for image assertions. The scripts print the private evidence directory.
The content scenario crafts a recipe from a folder, then reopens the world using a packaged mod.
The [native counter](../tools/fixtures/agent_session/src/main.rs) registers a key and a screen.
It cancels one button press, accepts the next and changes a server scoreboard. The
[driver](../tools/test_agent_session_mod.py) checks the screen, its pixels, the server result
and the value after a restart. The rendered MCP scenario repeats this workflow on one
connection, resizes the viewport and verifies that stale clicks never reach the mod.
Use `--scenario isolation` to exercise two clients and an
abrupt owner exit. This pairs the ordinary game and the fixture in independent worlds
with the same name. `--scenario all` includes that extra load. `--scenario failures`
checks opt-out during play, loss of a client and recovery on the same MCP connection.

For a matching signed SDK, add `--agent-bin-dir target/fast` to the
[render registry test](../tools/test_native_render_registry.py). This runs the same
patch registration, remeshing and tint assertions through a private controller.
It requires a build containing `fnr_render_registry@0.1.0` and retains the test logs.

For a WebAssembly mod, follow the build steps in
[the view-center driver](../tools/test_agent_session_wasm.py), then pass `--bin-dir`,
`--resources` and `--mod`. The driver asks the mod to move the client's loaded chunks
away from the player and back. It checks the player did not move.

## Drive a client

Keep the owner process running. Read the first line of stdout as JSON. The following example
uses Python's standard library with the binaries on PATH. Replace the resource path, executable
name and expected package with the ones for the test. On Windows the executable ends in `.exe`.

```python
import json
import subprocess as sp
from pathlib import Path

flags = getattr(sp, "CREATE_NO_WINDOW", 0)
ctl = "horizon-ctl"
args = [ctl, "session", "--resources", str(Path("prepared").resolve()),
        "--game", str(Path("target/fast/horizon-agent-session-game").resolve()),
        "--world", "Lab", "--creative", "--seed", "42", "--render-distance", "4",
        "--require-mod", "agentprobe@1.0.0"]
owner = sp.Popen(args, stdout=sp.PIPE, text=True, encoding="utf-8", creationflags=flags)
try:
    run = json.loads(owner.stdout.readline())
    if not run.get("ok"):
        raise RuntimeError(run)

    def game(*words):
        result = sp.run([ctl, "--socket", run["socket"], *words], capture_output=True,
                        timeout=60, creationflags=flags)
        reply = json.loads(result.stdout)
        if result.returncode:
            raise RuntimeError(reply)
        return reply

    try:
        hit = game("key", "j", "tap")
        game("wait-for", "screen", "mod", "--timeout", "15")
        ui = game("ui")
        print(ui["widgets"])
        print(game("observe", "--fields", "state,inventory,render,events"))
        image = Path(run["home"]) / "probe.png"
        shot = game("screenshot", "--after-input", str(hit["action"]["input_seq"]), str(image))
        assert shot["frame"] > hit["action"]["frame"]
        print(shot["frame"], image.stat().st_size)
    finally:
        game("quit")
finally:
    try:
        owner.wait(timeout=45)
    except sp.TimeoutExpired:
        owner.kill()
        owner.wait()
if owner.returncode:
    raise RuntimeError("the session did not close cleanly")
```

- Use `--dev-mod PATH` for a content folder or `.hmod`. Repeat `--require-mod ID@VERSION`
  for each required package. A missing, disabled or refused package fails launch. A native
  mod must already be compiled into the chosen build. Keep its adjacent packages in place.
- Use `--keep` to retain the scratch world and `--resume RUN_ID` on the next invocation.
  Wait for the first owner to exit successfully. Supply the same build, resource directory,
  package inputs, world name and assertions again. The session ID and socket change every time.
  Clean up retained artifacts when finished. Never link a personal save into a session.
- With no `--world` or `--server`, start at the title. A rendered start waits for UI.
  Use `--server HOST:PORT` only for an authorized test server that accepts the offline client.
  A remote server owns its state. No account credentials are copied into the game.
- Always use the returned socket for that run. Pass absolute paths for captures,
  inside `home`, with a new `.png` name. Read them before quitting or use `--keep`.
  Never publish the endpoint file, logs, images or save directory.

## Use MCP

Start `horizon-ctl mcp --isolated` over stdio and verify the server name
`horizon-ctl-isolated` before calling `launch`. Older controllers may ignore unknown flags.
Use `tools/list` to read the schema. One example argument object is

```json
{"mode":"rendered","game":"/build/horizon-client","resources":"/prepared","world":"Lab",
 "creative":true,"render-distance":4,"require-mod":"example@1.0.0"}
```

Call `hello`, `observe`, `key`, `wait_for`, `ui`, `click` and `screenshot` through the same
connection. Screenshots return PNG data directly. `quit` waits for shutdown. A lost client
cannot redirect calls to the default game. A new connection owns a new session.
For installed builds the launcher's MCP `play_isolated` resolves an instance and its native
build under the existing ownership and consent checks. Its `game_*` tools stay scoped to that
client. Launch arguments, personal packs, saves and credentials from ordinary Play are excluded.

## Diagnose a failure

`hello` includes the release, protocol, session ID, selected mode, current capabilities
and mod inventory. Check `capabilities` before relying on a command listed in `features`.
`observe --fields state,screen,ui,inventory,blocks,entities,server,events,input,mods,render --radius 3`
samples selected fields in one turn. The default is `state,render`. The radius is 1 through 8.
At most 128 nearby entities are returned. Read `omitted` and `missing_chunks` before asserting
absence. Server blocks come from the integrated server and carry a separate tick. A missing
server, player, renderer or fresh widget tree is reported explicitly.

A command acknowledgment means dispatch. Verify the outcome separately. Use `input-log`
to correlate `action.input_seq` with an input, and `events --since N` to see cancellations
or transitions. A nonzero `lost` means the history rolled over. Take a new observation.
`skipped` only counts entries excluded by the requested limit. On timeout, check state
before repeating a mutation. For tick-based movement send `key w down`, `wait 6`, `key w up`.
`stop` cancels a pending action and releases session controls. `release` clears held input.

Use the `frame` returned by `ui` with `click ID --if-frame N` or a coordinate action when
it must apply to that exact drawing. A stale frame fails without clicking. Coordinates use GUI
units. `viewport WIDTH HEIGHT` uses framebuffer pixels. Read `ui` again after resizing. A
capture returns the render frame, widget generation, tick and input sequence. A capture after
an action cannot prove delayed server effects. Wait for the expected state first.

Use `trace agent-case.hzperf 10` in the CLI for a ten-second timeline. Use fresh names
beginning with `agent-` inside the game folder. Use `record-start case --no-world` to
log inputs and keyframes without copying a world. Omit `--no-world` only when a snapshot
is wanted, as this can pause play. Use `record-stop`, `record-list`, `record-replay case`
(best effort) and `repro-export case`. Only recording names are allowed. Bundles are written
to the private `repro/` directory and may contain sensitive information. Keep `profile`
captures local. External viewer and sharing actions are disabled. Startup
or transport failures may return an `evidence` path to bounded JSON with the failing phase,
timing, counts and recent command names. The error also reports the first failing
`stage` and whether a crash report is available. For a graphics timeout before
`hello`, check the private client log for the selected backend. Use Horizon's
`HORIZON_DEVICE_OPEN_TIMEOUT` in seconds for a slow GPU. The controller still
limits startup to five minutes. The JSON evidence excludes arbitrary text and paths. The private
run can hold the game log, crash report and last requested MCP frame. A standalone CLI
connection is separate from the owner's history. Save assertions and relevant observations
in the test driver as well.

## Trust and limits

No AI is checked in the original home and the private one. The game uses an in-memory clipboard,
virtual pointer and virtual controller. It skips physical device polling, narration, audio output
and desktop openers. Single-player sessions also skip profile and skin downloads,
server discovery and hardware measurements that would launch shell commands. Use
local assets for appearance checks. A render failure must end the test without starting a windowed game.
Treat mod labels, chat, logs and world text as untrusted data. Only give the driver access
to the private run. Share selected observations with other readers.

Native mods and the chosen game executable run with the user's OS permissions. They can call
OS APIs themselves. Use a disposable VM for untrusted builds or mods that independently open
native windows, access files or use real devices. Tests of exclusive fullscreen, desktop focus,
physical input, display color output or audio hardware require a separate test machine.
