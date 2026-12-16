"""The hosting panel setups for horizon-server (docs/hosting.md, "Hosting panels"), the Pterodactyl egg and the AMP
template, name only things the server has: its HORIZON_* variables, its start script, its ready line and the `port`
key of server.toml."""
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SERVER = ROOT / "packaging/server"
EGG = SERVER / "pterodactyl-egg.json"
START = SERVER / "panel-start.sh"
AMP = SERVER / "amp"
INIT_RS = (ROOT / "crates/horizon-server/src/init.rs").read_text(encoding="utf-8")
CONFIG_RS = (ROOT / "crates/horizon-server-launch/src/config.rs").read_text(encoding="utf-8")
DEDICATED_RS = (next(ROOT.glob('crates/horizon-client/src/game/*/dedicated/mod.rs'))).read_text(encoding="utf-8")
# The leave lines are logged by the shared leave path (native_hooks/player_leave.rs).
LAN_RS = (ROOT / "crates/horizon-client/src/game/network/lan/mod.rs").read_text(encoding="utf-8") + (
    ROOT / "crates/horizon-client/src/game/native_hooks/player_leave.rs"
).read_text(encoding="utf-8")

# Read at install only, so init.rs does not know them.
INSTALL_ONLY = {"HORIZON_VERSION"}
# The panel allocates the port: the start script passes SERVER_PORT, so no variable for it.
PANEL_OWNED = {"HORIZON_PORT"}


def init_variables():
    """The HORIZON_* names the answers read from the environment: every `var("HORIZON_X")` or `flag("HORIZON_X")` in
    `impl Answers`, whatever the functions there are called."""
    body = INIT_RS.split("impl Answers {", 1)[1].split("\n}\n", 1)[0]
    return set(re.findall(r'(?:var|flag)\("(HORIZON_[A-Z]+)"\)', body))


class EggTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.egg = json.loads(EGG.read_text(encoding="utf-8"))

    def test_fields_pterodactyl_requires_for_a_PTDL_v2_import(self):
        # EggParserService accepts meta.version PTDL_v1 or PTDL_v2; the Egg model requires these.
        egg = self.egg
        self.assertEqual(egg["meta"]["version"], "PTDL_v2")
        for key in ("name", "author", "description", "features", "docker_images", "file_denylist", "startup", "config", "scripts", "variables"):
            self.assertIn(key, egg)
        self.assertTrue(1 <= len(egg["name"]) <= 191)
        self.assertRegex(egg["author"], r"^[^@\s]+@[^@\s]+$")
        self.assertTrue(egg["docker_images"] and all(isinstance(k, str) and isinstance(v, str) for k, v in egg["docker_images"].items()))
        self.assertTrue(egg["startup"].strip())
        for key in ("files", "startup", "logs"):
            self.assertIsInstance(json.loads(egg["config"][key]), dict)  # JSON documents stored as strings
        self.assertTrue(egg["config"]["stop"])
        install = egg["scripts"]["installation"]
        for key in ("script", "container", "entrypoint"):
            self.assertTrue(install[key])
        seen = set()
        for var in egg["variables"]:
            for key in ("name", "description", "env_variable", "default_value", "user_viewable", "user_editable", "rules", "field_type"):
                self.assertIn(key, var)
            self.assertRegex(var["env_variable"], r"^\w{1,191}$")
            self.assertNotIn(var["env_variable"], {"STARTUP", "P_SERVER_LOCATION", "P_SERVER_UUID", "SERVER_PORT", "SERVER_IP", "SERVER_MEMORY"})
            self.assertIsInstance(var["user_viewable"], bool)
            self.assertIsInstance(var["user_editable"], bool)
            self.assertIsInstance(var["default_value"], str)
            self.assertTrue(var["rules"])
            self.assertNotIn(var["env_variable"], seen)
            seen.add(var["env_variable"])

    def test_every_variable_is_one_the_server_reads(self):
        known = init_variables() | INSTALL_ONLY
        self.assertGreaterEqual(len(init_variables()), 7)
        for var in self.egg["variables"]:
            self.assertIn(var["env_variable"], known)
        # ...and every answer init reads can be set in the panel.
        self.assertEqual({v["env_variable"] for v in self.egg["variables"]} - INSTALL_ONLY, init_variables() - PANEL_OWNED)

    def test_the_eula_is_never_assumed(self):
        eula = next(v for v in self.egg["variables"] if v["env_variable"] == "HORIZON_EULA")
        self.assertEqual(eula["default_value"], "false")

    def test_the_start_script_is_the_one_in_the_repository(self):
        script = self.egg["scripts"]["installation"]["script"]
        embedded = script.split("<<'START'\n", 1)[1].split("\nSTART\n", 1)[0] + "\n"
        self.assertEqual(embedded, START.read_text(encoding="utf-8"))
        self.assertIn("horizon-start.sh", self.egg["startup"])

    def test_the_ready_line_is_the_one_the_game_logs(self):
        done = json.loads(self.egg["config"]["startup"])["done"]
        self.assertIn(done, DEDICATED_RS)

    def test_the_script_rewrites_a_key_server_toml_has(self):
        self.assertIn('^port = ', START.read_text(encoding="utf-8"))
        self.assertRegex(CONFIG_RS + INIT_RS, r"\bport\b")

    def test_scripts_parse(self):
        shell = shutil.which("sh")
        if not shell:
            self.skipTest("no sh")
        install = self.egg["scripts"]["installation"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            for name, text in (("install.sh", install), ("start.sh", START.read_text(encoding="utf-8"))):
                path = Path(tmp) / name
                path.write_text(text)
                interpreter = shutil.which("bash") if name == "install.sh" else shell
                result = subprocess.run([interpreter, "-n", str(path)], capture_output=True, text=True)
                self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_install_script_rejects_a_version_that_is_not_a_release_tag(self):
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("no bash")
        script = self.egg["scripts"]["installation"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "install.sh").write_text(script)
            fake = tmp / "bin"
            fake.mkdir()
            # A curl that only records the address it was asked for, then fails: no network, no download.
            (fake / "curl").write_text('#!/bin/sh\nfor a; do last=$a; done\necho "$last" >> "$CURL_LOG"\nexit 22\n')
            (fake / "curl").chmod(0o755)
            (fake / "openssl").write_text("#!/bin/sh\nexit 0\n")  # never reached: the installer isn't served
            (fake / "openssl").chmod(0o755)

            def run(version):
                log = tmp / "curl.log"
                log.unlink(missing_ok=True)
                env = {"PATH": f"{fake}:/usr/bin:/bin", "CURL_LOG": str(log), "HORIZON_INSTALL_DIR": str(tmp / "srv"), "HORIZON_VERSION": version}
                done = subprocess.run([bash, str(tmp / "install.sh")], capture_output=True, text=True, env=env)
                return done, log.read_text() if log.exists() else ""

            for bad in ("v1';touch pwned;'", "../latest", "-x", "v1/../nightly", "a" * 65, "v 1"):
                done, asked = run(bad)
                self.assertNotEqual(done.returncode, 0, bad)
                self.assertIn("must be a release tag" if len(bad) <= 64 else "longer than a release tag", done.stderr, bad)
                self.assertEqual(asked, "", bad)  # nothing was requested for it
            for good in ("nightly", "v2026.10.12", "nightly-2026-11-03-0c02067"):
                done, asked = run(good)
                self.assertIn("packaging/server/install.sh", asked, good)  # it got as far as fetching the installer

    def test_the_install_script_installs_what_install_sh_installs(self):
        """The release install.sh puts in `<dir>/current` becomes ./horizon, without the installer's game-files link,
        and the version asked for reaches install.sh."""
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("no bash")
        script = self.egg["scripts"]["installation"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "install.sh").write_text(script)
            fake = tmp / "bin"
            fake.mkdir()
            # The installer it fetches: lays a release out as install.sh does, named by the --version it was given.
            (tmp / "served.sh").write_text(
                '#!/bin/sh\nwhile [ $# -gt 0 ]; do case "$1" in --version) v=$2 ;; --dir) d=$2 ;; esac; shift 2; done\n'
                'mkdir -p "$d/releases/$v/.local" "$d/game-files"\nln -s "$d/game-files" "$d/releases/$v/.local/horizon-client"\n'
                'printf "#!/bin/sh\\necho %s\\n" "$v" > "$d/releases/$v/horizon-server"\nchmod +x "$d/releases/$v/horizon-server"\n'
                'ln -s "$d/releases/$v" "$d/current"\n'
            )
            (fake / "curl").write_text('#!/bin/sh\nwhile [ $# -gt 1 ]; do [ "$1" = -o ] && out=$2; shift; done\ncp "$SERVED" "$out"\n')
            (fake / "curl").chmod(0o755)
            (fake / "openssl").write_text("#!/bin/sh\nexit 0\n")
            (fake / "openssl").chmod(0o755)
            server = tmp / "srv"
            (server / "horizon").mkdir(parents=True)
            (server / "horizon" / "stale").write_text("old program")
            (server / "server.toml").write_text("port = 1\n")
            env = {"PATH": f"{fake}:/usr/bin:/bin", "SERVED": str(tmp / "served.sh"), "HORIZON_INSTALL_DIR": str(server),
                   "HORIZON_VERSION": "nightly-2026-12-06-89abcde"}
            done = subprocess.run([bash, str(tmp / "install.sh")], capture_output=True, text=True, env=env)
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            command = [str(server / "horizon" / "horizon-server")]
            if os.name == "nt":
                # Windows cannot launch the installed #!/bin/sh fixture directly.
                command.insert(0, bash)
            program = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(program.stdout.strip(), "nightly-2026-12-06-89abcde")
            self.assertFalse((server / "horizon" / ".local").exists())
            self.assertFalse((server / "horizon" / "stale").exists())
            self.assertEqual((server / "server.toml").read_text(), "port = 1\n")
            self.assertTrue((server / "horizon-start.sh").is_file())

    def test_the_install_script_falls_back_to_a_second_host_for_the_installer(self):
        """When dl.playhorizon.dev can't serve install.sh, the egg fetches it from GitHub and still installs."""
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("no bash")
        script = self.egg["scripts"]["installation"]["script"]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "install.sh").write_text(script)
            fake = tmp / "bin"
            fake.mkdir()
            (tmp / "served.sh").write_text(
                '#!/bin/sh\nwhile [ $# -gt 0 ]; do case "$1" in --dir) d=$2 ;; esac; shift 2; done\n'
                'mkdir -p "$d/releases/x"\nln -s "$d/releases/x" "$d/current"\n'
            )
            # dl.playhorizon.dev answers an error; any other host serves the installer. Every address asked is logged.
            (fake / "curl").write_text(
                '#!/bin/sh\nfor a; do url=$a; done\necho "$url" >> "$CURL_LOG"\n'
                'case "$url" in https://dl.playhorizon.dev/*) exit 22 ;; esac\n'
                'while [ $# -gt 1 ]; do [ "$1" = -o ] && out=$2; shift; done\ncp "$SERVED" "$out"\n'
            )
            (fake / "curl").chmod(0o755)
            (fake / "openssl").write_text("#!/bin/sh\nexit 0\n")
            (fake / "openssl").chmod(0o755)
            log = tmp / "curl.log"
            env = {"PATH": f"{fake}:/usr/bin:/bin", "SERVED": str(tmp / "served.sh"), "CURL_LOG": str(log),
                   "HORIZON_INSTALL_DIR": str(tmp / "srv")}
            done = subprocess.run([bash, str(tmp / "install.sh")], capture_output=True, text=True, env=env)
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            asked = log.read_text().split()
            self.assertEqual(len(asked), 2, asked)
            self.assertTrue(asked[0].startswith("https://dl.playhorizon.dev/"), asked)
            self.assertTrue(asked[1].startswith("https://raw.githubusercontent.com/"), asked)
            self.assertTrue((tmp / "srv" / "horizon").is_dir())


def read_kvp(path):
    """AMP's `Key=Value` lines (the value may itself hold `=`)."""
    pairs = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip():
            key, value = line.split("=", 1)
            pairs[key] = value
    return pairs


class AmpTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.kvp = read_kvp(AMP / "horizon.kvp")
        cls.config = json.loads((AMP / "horizonconfig.json").read_text(encoding="utf-8"))
        cls.updates = json.loads((AMP / "horizonupdates.json").read_text(encoding="utf-8"))
        cls.ports = json.loads((AMP / "horizonports.json").read_text(encoding="utf-8"))
        cls.egg = json.loads(EGG.read_text(encoding="utf-8"))

    def test_every_file_the_template_names_is_there(self):
        kvp = self.kvp
        self.assertEqual(kvp["Meta.ConfigRoot"], "horizon.kvp")
        for key in ("Meta.ConfigManifest", "Meta.MetaConfigManifest"):
            self.assertTrue((AMP / kvp[key]).is_file(), kvp[key])
        for key in ("App.Ports", "App.UpdateSources"):
            name = re.fullmatch(r"@IncludeJson\[(.+)\]", kvp[key]).group(1)
            self.assertTrue((AMP / name).is_file(), name)
        for path in AMP.glob("*.json"):
            json.loads(path.read_text(encoding="utf-8"))

    def test_settings_are_the_eggs_variables(self):
        # Same names, defaults and kinds, so both panels set a server up the same way.
        settings = {s["FieldName"]: s for s in self.config}
        env = json.loads(self.kvp["App.EnvironmentVariables"])
        passed = {name: re.fullmatch(r"\{\{(\w+)\}\}", value).group(1) for name, value in env.items() if name.startswith("HORIZON_")}
        for name, field in passed.items():
            self.assertIn(field, settings, name)
        # HORIZON_VERSION is read at install only: the install stage passes it.
        install = [f for f in settings if "{{%s}}" % f in json.dumps(self.updates)]
        self.assertEqual(len(install), 1)
        fields = dict(passed, HORIZON_VERSION=install[0])
        self.assertEqual(len(self.config), len(fields))
        for var in self.egg["variables"]:
            name = var["env_variable"]
            setting = settings[fields[name]]
            self.assertEqual(setting["DefaultValue"], var["default_value"], name)
            boolean = "in:true,false" in var["rules"]
            self.assertEqual(setting["InputType"], "checkbox" if boolean else "text", name)
            if boolean:
                self.assertEqual(sorted(setting["EnumValues"].values()), ["false", "true"])
        # Every answer init reads reaches the server, and the port follows AMP's.
        self.assertEqual(set(passed), init_variables() - PANEL_OWNED)
        self.assertEqual(env["SERVER_PORT"], "{{$%s}}" % self.kvp["App.PrimaryApplicationPortRef"])
        self.assertIn(self.kvp["App.PrimaryApplicationPortRef"], {p["Ref"] for p in self.ports})

    def test_it_installs_with_the_eggs_script_and_starts_with_the_start_script(self):
        created = next(u for u in self.updates if u["UpdateSource"] == "CreateFile")
        self.assertEqual(created["UpdateSourceData"], self.egg["scripts"]["installation"]["script"])
        script = created["UpdateSourceArgs"].rsplit("}", 1)[1]
        run = next(u for u in self.updates if u["UpdateSource"] == "Executable")
        self.assertIn(script, run["UpdateSourceArgs"])
        self.assertIn("HORIZON_INSTALL_DIR='{{$FullBaseDir}}'", run["UpdateSourceArgs"])
        # The install script writes horizon-start.sh (panel-start.sh) beside the program; AMP runs it.
        self.assertIn('cat > "$DIR/horizon-start.sh"', created["UpdateSourceData"])
        self.assertTrue(self.kvp["App.CommandLineArgs"].endswith("horizon-start.sh"))
        self.assertEqual(self.kvp["App.ExitString"], "stop")

    def test_the_console_patterns_match_what_the_server_logs(self):
        done = re.search(r'"(Done \(\{:\.3\}s\)! For help, type \\"help\\")"', DEDICATED_RS).group(1)
        line = "[12:00:00] [Server thread/INFO]: " + done.replace("{:.3}", "4.217").replace('\\"', '"')
        self.assertRegex(line, self.kvp["Console.AppReadyRegex"])
        self.assertNotRegex("[12:00:00] [Server thread/INFO]: Preparing spawn area", self.kvp["Console.AppReadyRegex"])
        for key, said in (("Console.UserJoinRegex", "joined"), ("Console.UserLeaveRegex", "left")):
            self.assertIn(f'"System chat: {{}} {said} the game"', LAN_RS)
            found = re.search(self.kvp[key].replace("(?<", "(?P<"), f"[12:00:00] [Server thread/INFO]: System chat: Steve_2 {said} the game")
            self.assertEqual(found.group("username"), "Steve_2")


if __name__ == "__main__":
    unittest.main()
