#!/usr/bin/env python3
"""Fixed-scene screenshots of Horizon for shader-pack work (README.md).

  scenes.py check SPEC
  scenes.py pregen SPEC
  scenes.py run SPEC OUT [PACK] [--only NAME,...] [--visible] [--displays A-B]
  scenes.py shell [--seed N]

Every run gets throwaway game folders, never the player's own, through
tools/lab.py's game_env; on Linux without DISPLAY it starts an Xvfb of its own.
The game is driven over horizon-ctl: one shared world, each scene's setup
commands, camera, time and weather, then a PNG per scene. After every picture
the camera is read back and a mismatch with the scene is reported.
"""
import argparse
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from tools import lab  # noqa: E402  (after sys.path, so a direct run finds it)

SCRATCH = Path(os.environ.get("HZ_SCRATCH") or tempfile.gettempdir()).resolve()
DEFAULT_DISPLAYS = range(90, 200)
DESKTOP_X = Path("/tmp/.X11-unix/X0")
DEFAULT_RESOLUTION = (1280, 720)
DEFAULT_SETTLE_SECONDS = 3
WEATHERS = ("clear", "rain", "thunder")
# Rain and thunder levels move 0.01 a game tick (Level.getRainLevel's fade), so a
# full change takes 100 ticks; 5 more allow for float rounding, and 20 more hold
# the settled weather before the settle time, as the Java client's scene runner
# waits. horizon-ctl reports only whether it rains, so the wait counts ticks.
WEATHER_RAMP_TICKS = 105
STABLE_TICKS = 20


# ---------------------------------------------------------------- scene files

class SpecError(ValueError):
    """A scene file this tool can't run, with a message saying what to fix."""


def _number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def option_text(value):
    """An option value as horizon-ctl's options-set takes it (enums by name)."""
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


def validate_spec(data, source="<spec>"):
    """A scene file's parsed JSON, checked and filled with its defaults."""
    if not isinstance(data, dict):
        raise SpecError(f"{source}: a scene file is a JSON object")
    version = data.get("version", 1)
    if version != 1:
        raise SpecError(f"{source}: unsupported version {version!r}; this tool reads version 1")
    seed = data.get("seed")
    if not isinstance(seed, (str, int)) or isinstance(seed, bool) or str(seed) == "":
        raise SpecError(f"{source}: seed must be a number or a non-empty string")
    resolution = data.get("resolution", list(DEFAULT_RESOLUTION))
    if (not isinstance(resolution, list) or len(resolution) != 2
            or not all(isinstance(v, int) and not isinstance(v, bool) and v > 0 for v in resolution)):
        raise SpecError(f"{source}: resolution must be [width, height], two positive integers")
    options = data.get("options", {})
    if not isinstance(options, dict):
        raise SpecError(f"{source}: options must be an object of option names to values")
    gamerules = data.get("gamerules", {})
    if not isinstance(gamerules, dict):
        raise SpecError(f"{source}: gamerules must be an object of rule names to values")
    settle = data.get("settle_seconds", DEFAULT_SETTLE_SECONDS)
    if not _number(settle) or settle < 0:
        raise SpecError(f"{source}: settle_seconds must be a number >= 0")
    raw_scenes = data.get("scenes")
    if not isinstance(raw_scenes, list) or not raw_scenes:
        raise SpecError(f"{source}: scenes must be a non-empty list")
    scenes, names = [], set()
    for index, scene in enumerate(raw_scenes):
        where = f"{source}: scenes[{index}]"
        if not isinstance(scene, dict):
            raise SpecError(f"{where} must be an object")
        name = scene.get("name")
        if (not isinstance(name, str)
                or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", name)
                or ".." in name):
            raise SpecError(
                f"{where}: name must be a safe filename (letters, digits, '.', '_', '-'; "
                "no '..' or path separators)")
        if name in names:
            raise SpecError(f"{where}: duplicate scene name {name!r}")
        names.add(name)
        dimension = scene.get("dimension")
        if not isinstance(dimension, str) or ":" not in dimension:
            raise SpecError(f"{where} ({name}): dimension must be a namespaced id such as minecraft:overworld")
        pos = scene.get("pos")
        if not isinstance(pos, list) or len(pos) != 3 or not all(_number(v) for v in pos):
            raise SpecError(f"{where} ({name}): pos must be [x, y, z]")
        for key in ("yaw", "pitch"):
            if not _number(scene.get(key)):
                raise SpecError(f"{where} ({name}): {key} must be a number")
        if not isinstance(scene.get("time"), int) or isinstance(scene.get("time"), bool):
            raise SpecError(f"{where} ({name}): time must be a whole number of ticks (0..24000)")
        weather = scene.get("weather", "clear")
        if weather not in WEATHERS:
            raise SpecError(f"{where} ({name}): weather must be one of {', '.join(WEATHERS)}")
        setup = scene.get("setup", [])
        if not isinstance(setup, list) or not all(isinstance(c, str) for c in setup):
            raise SpecError(f"{where} ({name}): setup must be a list of command strings")
        scene_settle = scene.get("settle_seconds", settle)
        if not _number(scene_settle) or scene_settle < 0:
            raise SpecError(f"{where} ({name}): settle_seconds must be a number >= 0")
        scenes.append({
            "name": name, "dimension": dimension, "pos": [float(v) for v in pos],
            "yaw": float(scene["yaw"]), "pitch": float(scene["pitch"]),
            "time": scene["time"], "weather": weather, "setup": list(setup),
            "settle_seconds": float(scene_settle),
        })
    return {
        "version": version, "seed": str(seed), "resolution": list(resolution),
        "options": dict(options), "gamerules": dict(gamerules),
        "settle_seconds": float(settle), "scenes": scenes,
        "world_from": data.get("world_from"),
    }


def load_spec(path):
    path = Path(path)
    try:
        data = json.loads(path.read_text())
    except OSError as error:
        raise SpecError(f"{path}: {error}")
    except json.JSONDecodeError as error:
        raise SpecError(f"{path}: not valid JSON: {error}")
    return validate_spec(data, str(path))


def world_for(spec_path):
    """The spec's pregenerated world: `<spec>.world`, or that of the spec its `world_from` names."""
    spec_path = Path(spec_path)
    try:
        other = json.loads(spec_path.read_text()).get("world_from")
    except (OSError, ValueError):
        other = None
    if other:
        return (spec_path.parent / other).with_suffix(".world")
    return spec_path.with_suffix(".world")


def camera_matches(scene, state):
    """Whether the game's camera is where `scene` put it, with no screen open."""
    player = state.get("player") or {}
    pos = player.get("position") or [0, 0, 0]
    yaw = player.get("yaw")
    if yaw is None:
        yaw = state.get("yaw")
    yaw = 0.0 if yaw is None else yaw
    pitch = player.get("pitch")
    if pitch is None:
        pitch = state.get("pitch")
    pitch = 0.0 if pitch is None else pitch
    dimension = state.get("dimension")
    detail = {"ok": False, "pos": pos, "yaw": yaw, "pitch": pitch,
              "screen": state.get("screen"), "dimension": dimension}
    want_dim = scene.get("dimension")
    dim_ok = want_dim is None or dimension == want_dim
    detail["ok"] = (all(abs(pos[k] - scene["pos"][k]) < 0.01 for k in range(3))
                    and abs((yaw - scene["yaw"] + 180) % 360 - 180) < 0.5
                    and abs(pitch - scene["pitch"]) < 0.5
                    and dim_ok
                    and state.get("screen") == "playing")
    return detail["ok"], detail


def launch_details(reply):
    """Extract (pid, socket, log) from a `horizon-ctl launch` (or `launch --wait`) reply."""
    if not isinstance(reply, dict):
        return None, None, None
    nested = reply.get("launch")
    info = nested if isinstance(nested, dict) else reply
    pid = info.get("pid")
    socket = info.get("socket")
    log = reply.get("log") or info.get("log")
    return (int(pid) if pid else None), socket, log


_COMMAND_ERROR_PREFIXES = (
    "unknown ",
    "incorrect ",
    "expected ",
    "invalid ",
    "could not ",
    "unable to ",
    "failed ",
    "no entity ",
    "no player ",
    "that position is not loaded",
    "an unexpected error",
    "cannot ",
    "can't ",
)


def command_failure(reply):
    """Return an error description if a `horizon-ctl command` reply failed, else None."""
    if not isinstance(reply, dict):
        return str(reply)
    if reply.get("error"):
        return str(reply["error"])
    if not reply.get("ok"):
        return str(reply)
    chat = reply.get("chat")
    if isinstance(chat, list):
        for line in chat:
            if not isinstance(line, str):
                continue
            stripped = line.strip()
            lowered = stripped.lower()
            if "<--[here]" in lowered or lowered.startswith(_COMMAND_ERROR_PREFIXES):
                return stripped
    return None


def run_command(session, text, context):
    """Run an in-game command and fail loudly on transport errors or chat error feedback."""
    reply = session.command(text)
    failure = command_failure(reply)
    if failure is not None:
        raise SystemExit(f"{context}: command {text!r} failed: {failure}")
    return reply


def weather_of(state):
    """The weather `state` reports, as a `weather` command word (None when unknown)."""
    weather = state.get("weather")
    if not isinstance(weather, dict):
        return None
    return "thunder" if weather.get("thundering") else "rain" if weather.get("raining") else "clear"


# ------------------------------------------------------------------- displays

def parse_displays(text):
    """`96-99` (or `96`) as a range of X display numbers."""
    low, _, high = str(text).strip().lstrip(":").partition("-")
    try:
        low, high = int(low), int(high.lstrip(":") or low)
    except ValueError:
        raise SystemExit(f"bad display range {text!r}: expected something like 96-99")
    if not 0 < low <= high:
        raise SystemExit(f"bad display range {text!r}: expected something like 96-99")
    return range(low, high + 1)


def display_range(arg=None):
    """--displays, else $HZ_DISPLAYS, else :90-:199."""
    text = arg or os.environ.get("HZ_DISPLAYS")
    return parse_displays(text) if text else DEFAULT_DISPLAYS


# -------------------------------------------------------------------- session

def _alive(pid):
    if os.name == "nt":
        # os.kill(pid, 0) would terminate the process on Windows: ask the OS instead.
        done = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/NH"],
                              capture_output=True, text=True)
        return str(pid) in done.stdout
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def resolve_binary(name, env_var, explicit=None):
    """--flag, else the environment, else the first built profile of the binary."""
    if explicit:
        return Path(explicit).resolve()
    if os.environ.get(env_var):
        return Path(os.environ[env_var]).resolve()
    target = lab.cargo_target()
    for profile in ("fast", "release", "debug"):
        path = lab.binary(target / profile, name)
        if path.exists():
            return path
    return lab.binary(target / "fast", name)


def prepared_resources(game):
    """The resources prepared beside a game install, as horizon-ctl's --game lookup finds them.

    horizon-ctl looks beside the --game binary, which is this tool's PID wrapper: resolve the
    real installation's resources before the wrapper replaces its path.
    """
    directory = Path(game).resolve().parent
    try:
        version = json.loads((directory / "research-lock.json").read_text())["minecraft"]["version"]
    except (OSError, ValueError, KeyError, TypeError):
        version = None
    root = directory / ".local" / "horizon-client"
    if version is not None:
        candidate = root / version
        return candidate if (candidate / "horizon-resources.json").is_file() else None
    found = [entry for entry in root.glob("*") if (entry / "horizon-resources.json").is_file()]
    return found[0] if len(found) == 1 else None


class Session:
    """One game run: throwaway folders, an optional Xvfb, and the horizon-ctl socket."""

    def __init__(self, seed, resolution=DEFAULT_RESOLUTION, pack=None, visible=False,
                 game=None, ctl=None, world=None, displays=None, resources=None):
        pack = Path(pack) if pack else None
        if pack is not None and not pack.exists():
            raise SystemExit(f"shader pack {pack} doesn't exist")
        self.ctl_path = resolve_binary("horizon-ctl", "HZ_CTL", ctl)
        self.game_path = resolve_binary("horizon-client", "HZ_GAME", game)
        if not self.ctl_path.exists():
            raise SystemExit(f"horizon-ctl not found at {self.ctl_path}: build it with "
                             "`cargo build --profile fast -p horizon-client`, or pass --ctl")
        if not self.game_path.exists():
            raise SystemExit(f"horizon-client not found at {self.game_path}: build it with "
                             "`cargo build --profile fast -p horizon-client`, or pass --game")

        # The desktop's X socket must survive the run: only X0 is watched, by name.
        self.desktop_x = DESKTOP_X.exists()
        self.isolated_display = displays is not None or bool(os.environ.get("HZ_DISPLAYS"))
        self.displays = displays if displays is not None else display_range()
        # Set before allocating, so a constructor that fails part way can still close cleanly.
        self.home_root = self.sock_dir = self.socket = self.pid_dir = None
        self.game_pid = self.xvfb = self.xvfb_display = None
        try:
            self.home_root = Path(tempfile.mkdtemp(prefix="hz-scenes-", dir=SCRATCH))
            self.pid_dir = self.home_root / "pids"
            self.pid_dir.mkdir()
            # Unix socket paths must stay under ~108 characters: a short scratch folder when needed.
            sock_base = SCRATCH
            if len(str(sock_base)) >= 80 and Path("/tmp").is_dir():
                sock_base = Path("/tmp")
            self.sock_dir = Path(tempfile.mkdtemp(prefix="hz", dir=sock_base))
            self.socket = self.sock_dir / "ctl.sock"
            self.home = self.home_root / "home"
            for sub in ("home", "launcher", "data", "config"):
                (self.home_root / sub).mkdir(parents=True, exist_ok=True)
            self.env = lab.game_env(
                HORIZON_HOME=self.home,
                HORIZON_LAUNCHER_HOME=self.home_root / "launcher",
                XDG_DATA_HOME=self.home_root / "data",
                XDG_CONFIG_HOME=self.home_root / "config",
            )
            (self.home / "shaderpacks").mkdir(parents=True, exist_ok=True)
            if pack is not None:
                if pack.is_dir():
                    shutil.copytree(pack, self.home / "shaderpacks" / pack.name)
                else:
                    shutil.copy(pack, self.home / "shaderpacks")
                self.env["HORIZON_SHADER_PACK"] = pack.name
            if world:
                shutil.copytree(world, self.home / "saves" / "T")

            display = self.start_display()
            if display is not None:
                self.env.pop("WAYLAND_DISPLAY", None)
                self.env["DISPLAY"] = f":{display}"
            width, height = resolution
            game_args = ["--width", str(width), "--height", str(height), "--no-pause"]
            if not visible:
                game_args.append("--offscreen")
            prepared = Path(resources).resolve() if resources else prepared_resources(self.game_path)
            if prepared is not None:
                game_args += ["--resources", str(prepared)]
            launch = ["launch", "--world", "T", "--seed", str(seed), "--creative", "--wait",
                      "--game", str(self.pid_wrapper(self.game_path)), *game_args]
            reply = self.ctl(*launch, timeout=300)
            pid, sock, log = launch_details(reply)
            if pid:
                self.game_pid = pid
            if reply.get("error") or not (pid or sock):
                tail = ""
                if log and Path(log).exists():
                    tail = "\n" + "\n".join(Path(log).read_text(errors="replace").splitlines()[-15:])
                raise SystemExit(f"the game did not start (no GPU or display?): "
                                 f"{reply.get('error') or reply}{tail}")
            if not self.wait_loaded():
                raise SystemExit("the world did not finish loading in 180 s: is the GPU busy or the "
                                 "world very large? The game's log is in HORIZON_HOME/logs.")
        except BaseException:
            self.close()
            raise

    def pid_wrapper(self, game):
        """A launcher script that starts the game in a session of its own and writes its PID,
        so `close` stops exactly this run's game and its children, never another process."""
        if os.name == "nt":
            return game
        pidfile = self.pid_dir / "game"
        wrapper = self.home_root / "game.sh"
        # setsid (Linux) makes the game lead its own process group, so close stops it and
        # its children together; macOS has no setsid, and there the PID alone is stopped.
        leader = "exec setsid " if shutil.which("setsid") else "exec "
        wrapper.write_text(
            "#!/bin/sh\n"
            f"{leader}sh -c 'echo $$ > \"$0\"; exec \"$@\"' {shlex.quote(str(pidfile))} "
            f"{shlex.quote(str(game))} \"$@\"\n")
        wrapper.chmod(0o755)
        return wrapper

    def own_game_pid(self):
        if self.pid_dir is not None:
            try:
                return int((self.pid_dir / "game").read_text().strip())
            except (OSError, ValueError):
                pass
        return self.game_pid

    def start_display(self):
        """An Xvfb of our own on Linux, or None.

        macOS and Windows draw offscreen without X, and an already-set display is
        used as it is unless --displays asks for a range of our own.
        """
        if sys.platform != "linux":
            return None
        if not self.isolated_display and (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
            return None
        xvfb = shutil.which("Xvfb")
        if xvfb is None:
            if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
                return None
            raise SystemExit(
                "no display and no Xvfb: the game draws offscreen but still needs an X server on "
                "Linux. Run in a desktop session, set DISPLAY, or install Xvfb (for example "
                "`apt install xvfb`).")
        import fcntl
        with open(Path(tempfile.gettempdir()) / "hz-scenes-xvfb.lock", "w") as pick:
            fcntl.flock(pick, fcntl.LOCK_EX)
            for number in self.displays:
                sock = Path(f"/tmp/.X11-unix/X{number}")
                if Path(f"/tmp/.X{number}-lock").exists() or sock.exists():
                    continue
                proc = subprocess.Popen(
                    [xvfb, f":{number}", "-screen", "0", "1920x1080x24", "-nolisten", "tcp"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                for _ in range(50):
                    if proc.poll() is not None:
                        break
                    if sock.exists():
                        time.sleep(0.2)
                        if proc.poll() is None:
                            self.xvfb = proc
                            self.xvfb_display = number
                            (self.pid_dir / "xvfb").write_text(f"{proc.pid}\n")
                            return number
                        break
                    time.sleep(0.1)
                proc.kill()
                proc.wait()
        first, last = self.displays[0], self.displays[-1]
        raise SystemExit(f"no free X display from :{first} to :{last}; pass --displays with a free range")

    def ctl(self, *words, timeout=60):
        try:
            done = subprocess.run(
                [str(self.ctl_path), "--socket", str(self.socket), *map(str, words)],
                env=self.env, capture_output=True, text=True, timeout=timeout, cwd=self.home)
        except subprocess.TimeoutExpired:
            return {"error": "timeout", "words": [str(w) for w in words]}
        try:
            return json.loads(done.stdout or "{}")
        except json.JSONDecodeError:
            return {"raw": done.stdout, "stderr": done.stderr}

    def command(self, text):
        return self.ctl("command", text)

    def ticks(self):
        """The game's client tick counter (`state`'s ticks), or None."""
        ticks = self.ctl("state").get("ticks")
        return ticks if isinstance(ticks, int) else None

    def wait_ticks(self, target, limit=60):
        """Until the client tick counter reaches `target` (at most `limit` seconds)."""
        end = time.time() + limit
        while time.time() < end:
            ticks = self.ticks()
            if ticks is None or ticks >= target:
                return ticks
            time.sleep(0.2)
        return None

    def wait_loaded(self, limit=180):
        """Until horizon-ctl wait-ready: player, view chunks and terrain are all ready."""
        reply = self.ctl("wait-ready", limit, timeout=limit + 30)
        return not reply.get("error")

    def close(self):
        if self.socket is not None:
            try:
                self.ctl("quit", timeout=15)
            except Exception:
                pass
        pid = self.own_game_pid()
        if pid:
            end = time.time() + 10  # `quit` saves the world first
            while _alive(pid) and time.time() < end:
                time.sleep(0.2)
            if _alive(pid):
                try:
                    if os.name == "nt":
                        subprocess.run(["taskkill", "/PID", str(pid), "/F", "/T"],
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    elif os.getpgid(pid) == pid:
                        os.killpg(pid, signal.SIGKILL)
                    else:
                        os.kill(pid, signal.SIGKILL)
                except OSError:
                    pass
        gone = []
        if self.xvfb is not None:
            if self.xvfb.poll() is None and not Path(f"/tmp/.X11-unix/X{self.xvfb_display}").exists():
                gone.append(f"X{self.xvfb_display}")
            self.xvfb.terminate()
            self.xvfb.wait()
            self.xvfb = None
        for folder in (self.home_root, self.sock_dir):
            if folder is not None:
                shutil.rmtree(folder, ignore_errors=True)
        if self.desktop_x and not DESKTOP_X.exists():
            gone.append(DESKTOP_X.name)
        if gone:
            print(f"WARNING: X display sockets {gone} disappeared during this run", file=sys.stderr)


# ---------------------------------------------------------------------- steps

def apply_options(session, options):
    """Pin the spec's options through horizon-ctl, which applies and saves them."""
    for key, value in options.items():
        reply = session.ctl("options-set", key, option_text(value))
        if reply.get("error"):
            print(f"WARNING: option {key}={option_text(value)}: {reply['error']}", file=sys.stderr)


def wait_weather(session, changed_at, name, weather):
    """The rain fade after a weather change, then a short hold (see WEATHER_RAMP_TICKS)."""
    need = WEATHER_RAMP_TICKS + STABLE_TICKS
    if changed_at is None:
        time.sleep(need / 20)
        return
    reached = session.wait_ticks(changed_at + need)
    if reached is None:
        raise SystemExit(f"{name}: the weather did not settle within {need} ticks of the change")
    print(f"{name}: weather {weather} from tick {changed_at}, settled by tick {reached}",
          file=sys.stderr, flush=True)


def place_scene(session, scene, hidden, sample_ticks=False):
    """Setup commands, camera, dimension, time and weather for one scene.

    Returns the tick counter just after the weather command (None when not sampled), so the
    weather wait starts there rather than before the setup and teleport.
    """
    name = scene["name"]
    for command in scene["setup"]:
        run_command(session, command, name)
    run_command(session, "gamemode spectator", name)
    x, y, z = scene["pos"]
    run_command(session,
                f"execute in {scene['dimension']} run tp @s {x} {y} {z} "
                f"{scene['yaw']} {scene['pitch']}",
                name)
    # The overworld's clock: `time set` has none in the Nether or the End (26.3).
    run_command(session, f"execute in minecraft:overworld run time set {scene['time']}", name)
    run_command(session, f"weather {scene['weather']}", name)
    changed_at = session.ticks() if sample_ticks else None
    if not hidden:
        session.ctl("key", "f1", "tap")
    time.sleep(1)
    if not session.wait_loaded(120):
        raise SystemExit(f"{name}: the world did not finish loading in 120 s")
    # The view again, after loading: a teleport into new chunks can settle late.
    look_reply = session.ctl("look", str(scene["yaw"]), str(scene["pitch"]))
    if isinstance(look_reply, dict) and look_reply.get("error"):
        raise SystemExit(f"{name}: look failed: {look_reply['error']}")
    return changed_at


def pregen(spec_path, displays=None, resources=None, game=None, ctl=None):
    """Generates the terrain around every scene once and keeps it beside the spec as
    `<spec>.world` (the player's own data: never shared); `run` starts from a copy."""
    spec = load_spec(spec_path)
    if spec.get("world_from"):
        raise SystemExit(f"{spec_path} takes its world from {spec['world_from']}: pregen that spec instead")
    session = Session(spec["seed"], tuple(spec["resolution"]), displays=displays,
                      resources=resources, game=game, ctl=ctl)
    try:
        apply_options(session, spec["options"])
        run_command(session, "gamemode spectator", "pregen")
        for scene in spec["scenes"]:
            x, y, z = scene["pos"]
            run_command(session, f"execute in {scene['dimension']} run tp @s {x} {y} {z}", scene["name"])
            time.sleep(1)
            if not session.wait_loaded(240):
                raise SystemExit(f"{scene['name']}: the world did not finish loading in 240 s")
            print("generated", scene["name"], flush=True)
        run_command(session, "execute in minecraft:overworld run tp @s 0 100 0", "pregen")
        if not session.wait_loaded(240):
            raise SystemExit("the world did not finish loading in 240 s after returning to spawn")
        reply = session.ctl("save", timeout=120)
        if not reply.get("ok"):
            raise SystemExit(f"the world did not save: {reply.get('error') or reply}")
        target = world_for(spec_path)
        staging = target.with_name(target.name + ".new")
        previous = target.with_name(target.name + ".old")
        shutil.rmtree(staging, ignore_errors=True)
        shutil.rmtree(previous, ignore_errors=True)
        try:
            shutil.copytree(session.home / "saves" / "T", staging)
        except BaseException:
            shutil.rmtree(staging, ignore_errors=True)
            raise
        if target.exists():
            target.rename(previous)
        try:
            staging.rename(target)
        except BaseException:
            if previous.exists():
                previous.rename(target)
            raise
        shutil.rmtree(previous, ignore_errors=True)
        print("saved", target)
    finally:
        session.close()


def run(spec_path, out, pack=None, visible=False, only=None, displays=None, resources=None,
        game=None, ctl=None):
    spec = load_spec(spec_path)
    if only is not None:
        known = {scene["name"] for scene in spec["scenes"]}
        unknown = sorted(set(only) - known)
        if unknown or not only:
            available = ", ".join(scene["name"] for scene in spec["scenes"])
            raise SystemExit(f"unknown --only scene(s): {', '.join(unknown) or '(empty)'} "
                             f"(available: {available})")
    out = Path(out).resolve()  # horizon-ctl runs in the game home: a relative path would land there
    out.mkdir(parents=True, exist_ok=True)
    world = world_for(spec_path)
    session = Session(spec["seed"], tuple(spec["resolution"]), pack, visible, game=game, ctl=ctl,
                      world=world if world.is_dir() else None, displays=displays, resources=resources)
    if not world.is_dir():
        print(f"note: no {world.name}; generating the world in this run (pregen makes later runs faster)",
              file=sys.stderr)
    timing, cameras = [], {}
    try:
        apply_options(session, spec["options"])
        for rule, value in spec["gamerules"].items():
            run_command(session, f"gamerule {rule} {option_text(value)}", "gamerules")
        session.ctl("close")
        hidden = False
        weather_now = weather_of(session.ctl("state"))
        left = set(only) if only is not None else None
        for scene in spec["scenes"]:
            started = time.time()
            changed = scene["weather"] != weather_now
            weather_now = scene["weather"]
            changed_at = place_scene(session, scene, hidden, changed)
            hidden = True
            if changed:
                wait_weather(session, changed_at, scene["name"], scene["weather"])
            time.sleep(scene["settle_seconds"])
            if left is None or scene["name"] in left:
                shot = out / f"{scene['name']}.png"
                shot.unlink(missing_ok=True)  # a failed capture must not leave an older picture
                reply = session.ctl("screenshot", str(shot))
                if not reply.get("ok"):
                    shot.unlink(missing_ok=True)
                    print(f"WARNING {scene['name']}: screenshot failed: {reply}", file=sys.stderr)
                ok, camera = camera_matches(scene, session.ctl("state"))
                cameras[scene["name"]] = camera
                if not ok:
                    print(f"WARNING {scene['name']}: camera {camera['pos']} "
                          f"{camera['yaw']}/{camera['pitch']} dim {camera['dimension']} "
                          f"screen {camera['screen']} differs from the scene", file=sys.stderr)
            timing.append((scene["name"], round(time.time() - started, 1)))
            if left is not None:
                left.discard(scene["name"])
                if not left:
                    break  # setups only accumulate forward: later scenes can't change these
        (out / "cameras.json").write_text(json.dumps(cameras, indent=1))
        latest = session.home / "logs" / "latest.log"
        (out / "log.txt").write_text(latest.read_text(errors="replace") if latest.exists() else "")
        (out / "status.json").write_text(json.dumps(session.ctl("status")))
    finally:
        session.close()
    (out / "timing.json").write_text(json.dumps(timing))
    return timing


def check(spec_path, displays=None, resources=None, game=None, ctl=None):
    """What a run needs, without starting anything: the spec and the pieces around it."""
    problems = []
    try:
        spec = load_spec(spec_path)
    except SpecError as error:
        print(f"PROBLEM: {error}")
        return 1
    print(f"{spec_path}: {len(spec['scenes'])} scenes, {spec['resolution'][0]}x{spec['resolution'][1]}, "
          f"seed {spec['seed']}")
    for label, path in (("horizon-ctl", resolve_binary("horizon-ctl", "HZ_CTL", ctl)),
                        ("horizon-client", resolve_binary("horizon-client", "HZ_GAME", game))):
        if path.exists():
            print(f"{label}: {path}")
        else:
            problems.append(f"{label} not found at {path}: build it with "
                            "`cargo build --profile fast -p horizon-client`")
    if resources and not Path(resources).is_dir():
        problems.append(f"resources folder {resources} doesn't exist")
    if sys.platform == "linux" and not (os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY")):
        if shutil.which("Xvfb"):
            print("display: none set; a run will start its own Xvfb")
        else:
            problems.append("no DISPLAY and no Xvfb: install Xvfb (for example `apt install xvfb`) "
                            "or run in a desktop session")
    for problem in problems:
        print(f"PROBLEM: {problem}")
    if not problems:
        print("ready: a run still needs a GPU, a Minecraft install and a shader pack")
    return 1 if problems else 0


def shell(seed, visible, displays=None, resources=None, game=None, ctl=None):
    session = Session(seed, visible=visible, displays=displays, resources=resources,
                      game=game, ctl=ctl)
    print("ready; horizon-ctl words per line (e.g. `command locate biome minecraft:lush_caves`)")
    try:
        for line in sys.stdin:
            words = line.split()
            if words:
                reply = (session.command(" ".join(words[1:])) if words[0] == "command"
                         else session.ctl(*words))
                print(json.dumps(reply)[:4000], flush=True)
    finally:
        session.close()


def main():
    parser = argparse.ArgumentParser(description="Fixed-scene screenshots of Horizon (README.md).")
    sub = parser.add_subparsers(dest="cmd", required=True)
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--displays", help="Xvfb display range on Linux, e.g. 96-99 "
                                           "(default: $HZ_DISPLAYS, else :90-:199)")
    common.add_argument("--resources", help="prepared resources (default: horizon-ctl's own)")
    common.add_argument("--game", help="horizon-client binary (default: $HZ_GAME, else the build tree)")
    common.add_argument("--ctl", help="horizon-ctl binary (default: $HZ_CTL, else the build tree)")

    check_parser = sub.add_parser("check", parents=[common], help="what a run needs, starting nothing")
    check_parser.add_argument("spec")
    pregen_parser = sub.add_parser("pregen", parents=[common], help="generate the shared world once")
    pregen_parser.add_argument("spec")
    run_parser = sub.add_parser("run", parents=[common], help="photograph every scene")
    run_parser.add_argument("spec")
    run_parser.add_argument("out")
    run_parser.add_argument("pack", nargs="?", help="shader pack zip or folder (default: $HORIZON_SCENE_SHADER_PACK)")
    run_parser.add_argument("--visible", action="store_true", help="show the game window")
    run_parser.add_argument("--only", help="comma-separated scene names")
    shell_parser = sub.add_parser("shell", parents=[common], help="type horizon-ctl commands")
    shell_parser.add_argument("--seed", default="5")
    shell_parser.add_argument("--visible", action="store_true")
    args = parser.parse_args()

    displays = parse_displays(args.displays) if args.displays else None
    # Harnesses have their prepared files at $HORIZON_TEST_RESOURCES; use them when no --resources.
    resources = args.resources or os.environ.get("HORIZON_TEST_RESOURCES")
    if args.cmd == "check":
        return check(args.spec, displays, resources, args.game, args.ctl)
    if args.cmd == "pregen":
        pregen(args.spec, displays, resources, args.game, args.ctl)
    elif args.cmd == "run":
        pack = args.pack or os.environ.get("HORIZON_SCENE_SHADER_PACK")
        only = ({name.strip() for name in args.only.split(",") if name.strip()}
                if args.only is not None else None)
        timing = run(args.spec, args.out, pack, args.visible, only, displays,
                     resources, args.game, args.ctl)
        print(json.dumps(timing))
    else:
        shell(args.seed, args.visible, displays, resources, args.game, args.ctl)
    return 0


if __name__ == "__main__":
    sys.exit(main())