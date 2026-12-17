"""The Homebrew cask packaging script renders the release's versions and .dmg checksums."""
import base64
import os
import shlex
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "packaging/macos/homebrew-cask.sh"
BASH = shutil.which("bash")
POSIX_BASH = BASH is not None and not (
    os.name == "nt" and os.path.basename(os.path.dirname(os.path.normcase(BASH))) in ("system32", "windowsapps"))

ARM_SHA = "11" * 32
INTEL_SHA = "22" * 32


def sums_file(folder, arm=ARM_SHA, intel=INTEL_SHA):
    path = Path(folder) / "SHA256SUMS"
    lines = []
    if arm is not None:
        lines.append(f"{arm}  horizon-launcher-macos-arm64.dmg")
    if intel is not None:
        lines.append(f"{intel} *horizon-launcher-macos-x64.dmg")
    lines.append(f"{'33' * 32}  horizon-launcher-windows-x64.zip")
    path.write_text("\n".join(lines) + "\n")
    return path


@unittest.skipUnless(POSIX_BASH, "the cask script runs in a POSIX bash")
class HomebrewCaskTests(unittest.TestCase):
    def render(self, version="0.2.99", arm=ARM_SHA, intel=INTEL_SHA):
        with tempfile.TemporaryDirectory() as folder:
            sums = sums_file(folder, arm=arm, intel=intel)
            out = Path(folder) / "horizon.rb"
            result = subprocess.run([BASH, str(SCRIPT), "render", version, str(sums), str(out)],
                                    text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            return out.read_text()

    def test_render_pins_version_and_both_arch_dmg_checksums(self):
        cask = self.render()
        self.assertIn('cask "horizon" do', cask)
        self.assertIn('version "0.2.99"', cask)
        arm = cask.split("on_arm do", 1)[1].split("end", 1)[0]
        intel = cask.split("on_intel do", 1)[1].split("end", 1)[0]
        self.assertIn(
            "https://github.com/horizon-rust/horizon/releases/download/launcher@#{version}/"
            "horizon-launcher-macos-arm64.dmg", arm)
        self.assertIn(f'sha256 "{ARM_SHA}"', arm)
        self.assertIn(
            "https://github.com/horizon-rust/horizon/releases/download/launcher@#{version}/"
            "horizon-launcher-macos-x64.dmg", intel)
        self.assertIn(f'sha256 "{INTEL_SHA}"', intel)
        self.assertIn("auto_updates true", cask)
        self.assertIn("depends_on macos: :monterey", cask)
        self.assertIn('app "Horizon.app"', cask)

    def test_render_refuses_a_release_missing_a_mac_dmg_checksum(self):
        with tempfile.TemporaryDirectory() as folder:
            sums = sums_file(folder, intel=None)
            out = Path(folder) / "horizon.rb"
            result = subprocess.run([BASH, str(SCRIPT), "render", "0.2.99", str(sums), str(out)],
                                    text=True, capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("horizon-launcher-macos-x64.dmg", result.stderr)
            self.assertFalse(out.exists())

    def test_update_creates_the_cask_in_the_tap_with_the_generated_content(self):
        with tempfile.TemporaryDirectory() as folder:
            sums = sums_file(folder)
            calls = Path(folder) / "gh-calls"
            wrapper = """
gh() {
  local line="${1:-}" arg
  shift || true
  for arg in "$@"; do line+=" $(printf '%q' "$arg")"; done
  printf '%s\\n' "$line" >> "$GH_CALLS"
  case "$line" in
    *" -X PUT "*) printf 'https://github.com/example/tap/commit/abc\\n' ;;
    *) return 1 ;;
  esac
}
export -f gh
source "$1" update "$2" "$3"
"""
            env = dict(os.environ, GH_TOKEN="test-token", GH_CALLS=str(calls), TAP_REPOSITORY="example/tap")
            result = subprocess.run([BASH, "-c", wrapper, "_", str(SCRIPT), "0.2.99", str(sums)],
                                    env=env, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            lines = calls.read_text().splitlines()
            get = shlex.split(lines[0])
            put = shlex.split(lines[1])
            self.assertEqual(get[:2], ["api", "repos/example/tap/contents/Casks/horizon.rb?ref=main"])
            self.assertIn("--jq", get)
            self.assertEqual(put[:5], ["api", "-X", "PUT", "repos/example/tap/contents/Casks/horizon.rb", "-f"])
            self.assertIn("message=Horizon 0.2.99", put)
            self.assertIn("branch=main", put)
            self.assertIn("--jq", put)
            self.assertFalse(any(arg.startswith("sha=") for arg in put))
            content = next(arg[len("content="):] for arg in put if arg.startswith("content="))
            rendered = self.render()
            self.assertEqual(base64.b64decode(content).decode(), rendered)
            self.assertIn("Updated example/tap Casks/horizon.rb to Horizon 0.2.99", result.stdout)

    def test_update_without_a_token_skips_the_tap(self):
        with tempfile.TemporaryDirectory() as folder:
            sums = sums_file(folder)
            env = {**os.environ, "GH_TOKEN": ""}
            result = subprocess.run([BASH, str(SCRIPT), "update", "0.2.99", str(sums)],
                                    env=env, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("skipping the Homebrew tap update", result.stdout)


if __name__ == "__main__":
    unittest.main()
