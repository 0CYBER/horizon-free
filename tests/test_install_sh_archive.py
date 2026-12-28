"""packaging/server/install.sh --archive: a bad archive never costs the installed release.

PURPOSE: an unknown-extension archive, or one holding no horizon-server, used to fall through to the
folder the installer ran from and delete the installed release before failing (#30552); a symlinked
.local in the archive sent the game-files link into another folder.
REFS: tests/install_sh_signature.sh (the signed-list side), docs/server.md.
Headless, no network: --archive installs unchecked, and a fake uname picks the Linux x86-64 build.
"""

import io
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
INSTALL = ROOT / "packaging/server/install.sh"
SERVER = b"#!/bin/sh\necho new\n"


def tar_gz(path, members):
    """members: (name, bytes-or-None-for-a-folder, mode) or (name, ("link", target), mode)."""
    with tarfile.open(path, "w:gz") as tar:
        for name, data, mode in members:
            info = tarfile.TarInfo(name)
            info.mode = mode
            if isinstance(data, tuple):
                info.type = tarfile.SYMTYPE
                info.linkname = data[1]
                tar.addfile(info)
            elif data is None:
                info.type = tarfile.DIRTYPE
                tar.addfile(info)
            else:
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))


@unittest.skipIf(os.name == "nt", "install.sh is for Linux and macOS")
class InstallShArchive(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        w = Path(self.tmp.name)
        self.dir, self.bin, self.cwd = w / "inst", w / "bin", w / "cwd"
        # The folder the installer runs from holds an executable horizon-server: the old fall-through.
        self.cwd.mkdir(parents=True)
        (self.cwd / "horizon-server").write_bytes(b"#!/bin/sh\necho cwd\n")
        (self.cwd / "horizon-server").chmod(0o755)
        # An installed release of the tag under test, linked in as current.
        self.release = self.dir / "releases/mybuild"
        self.release.mkdir(parents=True)
        (self.release / "keep.txt").write_text("keep\n")
        (self.release / "horizon-server").write_bytes(b"#!/bin/sh\necho old\n")
        (self.release / "horizon-server").chmod(0o755)
        (self.dir / "current").symlink_to(self.release)
        fake = w / "fake"
        fake.mkdir()
        (fake / "uname").write_text('#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Linux ;; esac\n')
        (fake / "uname").chmod(0o755)
        self.fake = fake
        self.env = {**os.environ, "PATH": f"{fake}:{os.environ['PATH']}", "HOME": str(w)}

    def install(self, archive, version="mybuild", umask=None):
        return subprocess.run(
            ["sh", str(INSTALL), "--archive", str(archive), "--version", version,
             "--dir", str(self.dir), "--bin", str(self.bin)],
            cwd=self.cwd, env=self.env, capture_output=True, text=True, timeout=60,
            preexec_fn=(lambda: os.umask(umask)) if umask is not None else None)

    def fake_mv_interrupting_after_backup(self, sig, fail_restore=False):
        """An mv that really moves, then signals the installer once the old release is set aside.

        With fail_restore, moving the set-aside release back (the only move out of .previous) fails.
        """
        refuse = ('case "$1" in */.previous.*/release) exit 1 ;; esac\n'
                  if fail_restore else "")
        mv = self.fake / "mv"
        mv.write_text(
            "#!/bin/sh\n"
            f"{refuse}"
            f'"{shutil.which("mv")}" "$@"\n'
            "status=$?\n"
            'case "$2" in\n'
            "  */.previous.*/release)\n"
            f'    kill -{sig} "$PPID"\n'
            "    ;;\n"
            "esac\n"
            "exit $status\n")
        mv.chmod(0o755)

    def assert_kept(self, run, message):
        self.assertNotEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertIn(message, run.stderr)
        self.assertEqual((self.release / "keep.txt").read_text(), "keep\n")
        self.assertEqual(os.readlink(self.dir / "current"), str(self.release))
        self.assertEqual([p.name for p in (self.dir / "releases").iterdir()], ["mybuild"])

    def archive(self, name, members):
        path = Path(self.tmp.name) / name
        tar_gz(path, members)
        return path

    def test_unknown_extension_keeps_the_installed_release(self):
        bad = Path(self.tmp.name) / "build.rar"
        bad.write_text("not an archive\n")
        self.assert_kept(self.install(bad), "isn't a .tar.gz or .zip archive")

    def test_archive_without_horizon_server_keeps_the_installed_release(self):
        empty = self.archive("empty.tar.gz", [("pkg/readme", b"hi\n", 0o644)])
        self.assert_kept(self.install(empty), "holds no horizon-server")

    def test_non_executable_horizon_server_keeps_the_installed_release(self):
        flat = self.archive("flat.tar.gz", [("pkg/horizon-server", SERVER, 0o644)])
        self.assert_kept(self.install(flat), "isn't executable")

    def test_corrupt_archive_keeps_the_installed_release(self):
        corrupt = Path(self.tmp.name) / "corrupt.tar.gz"
        corrupt.write_bytes(b"not gzip at all")
        run = self.install(corrupt)
        self.assertNotEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual((self.release / "keep.txt").read_text(), "keep\n")

    def test_symlinked_local_is_dropped_not_followed(self):
        victim = Path(self.tmp.name) / "victim"
        victim.mkdir()
        (victim / "horizon-client").write_text("precious\n")
        evil = self.archive("evil.tar.gz", [
            ("pkg/horizon-server", SERVER, 0o755),
            ("pkg/.local", ("link", str(victim)), 0o777),
        ])
        run = self.install(evil)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual((victim / "horizon-client").read_text(), "precious\n")
        self.assertFalse((self.release / ".local").is_symlink())
        self.assertEqual(os.readlink(self.release / ".local/horizon-client"),
                         str(self.dir / "game-files/horizon-client"))

    def test_current_that_is_a_folder_is_refused_before_anything_changes(self):
        (self.dir / "current").unlink()
        (self.dir / "current").mkdir()
        (self.dir / "current/keep.txt").write_text("keep\n")
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        run = self.install(good)
        self.assertNotEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertIn("current isn't a link", run.stderr)
        self.assertEqual((self.release / "keep.txt").read_text(), "keep\n")
        self.assertEqual((self.dir / "current/keep.txt").read_text(), "keep\n")

    def test_reinstalling_a_tag_replaces_it_and_leaves_no_staging(self):
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        run = self.install(good)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertFalse((self.release / "keep.txt").exists())
        self.assertEqual(subprocess.run([str(self.bin / "horizon-server")],
                                        capture_output=True, text=True).stdout, "new\n")
        self.assertEqual([p.name for p in (self.dir / "releases").iterdir()], ["mybuild"])

    def test_horizon_server_at_the_archive_root_installs(self):
        root = self.archive("root.tar.gz", [("horizon-server", SERVER, 0o755)])
        run = self.install(root)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(subprocess.run([str(self.release / "horizon-server")],
                                        capture_output=True, text=True).stdout, "new\n")

    def test_launcher_link_is_replaced_not_written_through(self):
        victim = Path(self.tmp.name) / "victim.txt"
        victim.write_text("precious\n")
        self.bin.mkdir(parents=True)
        (self.bin / "horizon-server").symlink_to(victim)
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        run = self.install(good)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(victim.read_text(), "precious\n")
        self.assertFalse((self.bin / "horizon-server").is_symlink())

    def test_interrupted_after_setting_the_old_release_aside_restores_it(self):
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        for sig, code in (("HUP", 129), ("INT", 130), ("TERM", 143)):
            with self.subTest(signal=sig):
                self.fake_mv_interrupting_after_backup(sig)
                run = self.install(good)
                self.assertEqual(run.returncode, code, run.stdout + run.stderr)
                self.assertEqual((self.release / "keep.txt").read_text(), "keep\n")
                self.assertEqual(os.readlink(self.dir / "current"), str(self.release))
                self.assertEqual([p.name for p in (self.dir / "releases").iterdir()], ["mybuild"])

    def test_failed_restore_reports_the_retained_backup_without_masking_the_signal(self):
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        self.fake_mv_interrupting_after_backup("TERM", fail_restore=True)
        run = self.install(good)
        self.assertEqual(run.returncode, 143, run.stdout + run.stderr)
        self.assertFalse(self.release.exists())
        retained = re.search(rf"{re.escape(str(self.dir))}/releases/\.previous\.[^/\s]+/release",
                             run.stderr)
        self.assertIsNotNone(retained, run.stderr)
        self.assertEqual((Path(retained.group(0)) / "keep.txt").read_text(), "keep\n")

    def test_replacing_launchers_preserves_their_permissions_under_a_tight_umask(self):
        self.bin.mkdir(parents=True)
        for tool, mode in (("horizon-server", 0o755), ("horizon-prepare", 0o750)):
            (self.bin / tool).write_text("#!/bin/sh\necho old\n")
            (self.bin / tool).chmod(mode)
        good = self.archive("good.tar.gz", [("pkg/horizon-server", SERVER, 0o755)])
        run = self.install(good, umask=0o077)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        for tool, mode in (("horizon-server", 0o755), ("horizon-prepare", 0o750)):
            self.assertEqual((self.bin / tool).stat().st_mode & 0o7777, mode, tool)
            self.assertIn("current/" + tool, (self.bin / tool).read_text())

    @unittest.skipUnless(shutil.which("unzip"), "unzip needed")
    def test_zip_archive_installs(self):
        path = Path(self.tmp.name) / "build.zip"
        with zipfile.ZipFile(path, "w") as z:
            info = zipfile.ZipInfo("pkg/horizon-server")
            info.external_attr = 0o755 << 16
            z.writestr(info, SERVER)
        run = self.install(path)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertEqual(subprocess.run([str(self.release / "horizon-server")],
                                        capture_output=True, text=True).stdout, "new\n")


if __name__ == "__main__":
    unittest.main()
