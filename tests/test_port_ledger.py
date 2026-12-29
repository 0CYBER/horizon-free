import contextlib
import io
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

try:
    from .test_class_index import Pool
except ImportError:  # unittest discover -s tests imports this module at top level
    from test_class_index import Pool
from tools import port_ledger

SCRIPT = Path(port_ledger.__file__).resolve()


def setUpModule():
    """The builds here keep what they parse in their own output folder, whatever the caller's environment says."""
    environment = mock.patch.dict(os.environ)
    environment.start()
    unittest.addModuleCleanup(environment.stop)
    os.environ.pop("PORT_LEDGER_PARSED", None)


def class_bytes(name: str, parent: str, fields: tuple[str, ...] = (), methods: tuple[str, ...] = ()) -> bytes:
    """A small class file with declared int fields and abstract methods."""
    pool = Pool()
    this, super_ = pool.cls(name), pool.cls(parent)
    encoded_fields = [struct.pack(">HHHH", 1, pool.utf8(field), pool.utf8("I"), 0) for field in fields]
    encoded_methods = [struct.pack(">HHHH", 0x0401, pool.utf8(method), pool.utf8("()V"), 0) for method in methods]
    return (b"\xca\xfe\xba\xbe" + struct.pack(">HH", 0, 69) + pool.bytes()
            + struct.pack(">HHHH", 0x0421, this, super_, 0)
            + struct.pack(">H", len(encoded_fields)) + b"".join(encoded_fields)
            + struct.pack(">H", len(encoded_methods)) + b"".join(encoded_methods) + struct.pack(">H", 0))


class PortLedgerJarOnlyTests(unittest.TestCase):
    def test_truncated_class_cannot_replace_the_ledger_even_on_retry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            jar, out = root / "game.jar", root / "output"
            env = dict(os.environ, PORT_LEDGER_ROOT=str(root), PORT_LEDGER_OUT=str(out))

            def build():
                return subprocess.run([sys.executable, str(SCRIPT), "build", "--jobs", "1", "--jar", str(jar)],
                                      cwd=root, env=env, capture_output=True, text=True, timeout=30)

            def write_jar(second):
                with zipfile.ZipFile(jar, "w") as archive:
                    archive.writestr("net/minecraft/First.class", class_bytes(
                        "net/minecraft/First", "java/lang/Object", methods=("tick",)))
                    archive.writestr("net/minecraft/Second.class", second)

            data = class_bytes("net/minecraft/Second", "java/lang/Object", methods=("run",))
            write_jar(data)
            done = build()
            self.assertEqual(done.returncode, 0, done.stderr)
            ledger = out / "ledger.json"
            complete = ledger.read_bytes()
            self.assertIn("net/minecraft/Second#run", json.loads(complete)["methods"])
            write_jar(data[:-1])
            for _ in range(2):
                done = build()
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("net/minecraft/Second.class", done.stderr)
                self.assertEqual(ledger.read_bytes(), complete)

    def test_default_build_inventories_the_lab_imported_jars(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "research-lock.json").write_text(json.dumps({"minecraft": {"version": "fixture"}}),
                                                    encoding="utf-8")
            jars = root / ".local/minecraft/fixture/jars"
            jars.mkdir(parents=True)
            for filename, name, method in (("client.jar", "ClientOnly", "clientTick"),
                                           ("server-game.jar", "ServerOnly", "serverTick")):
                with zipfile.ZipFile(jars / filename, "w") as archive:
                    archive.writestr(f"net/minecraft/test/{name}.class", class_bytes(
                        f"net/minecraft/test/{name}", "java/lang/Object", methods=(method,)))
            out = root / "output"
            env = dict(os.environ, PORT_LEDGER_ROOT=str(root), PORT_LEDGER_OUT=str(out),
                       HOME=str(root / "home"), APPDATA=str(root / "appdata"))
            done = subprocess.run([sys.executable, str(SCRIPT), "build", "--jobs", "1"],
                                  cwd=root, env=env, capture_output=True, text=True, timeout=30)
            self.assertEqual(done.returncode, 0, done.stderr)
            ledger = json.loads((out / "ledger.json").read_text(encoding="utf-8"))
            self.assertEqual(set(ledger["methods"]), {
                "net/minecraft/test/ClientOnly#clientTick",
                "net/minecraft/test/ServerOnly#serverTick",
            })

    def test_jar_only_and_partial_sources_preserve_field_and_stale_citations(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rust = root / "crates/example/src/lib.rs"
            rust.parent.mkdir(parents=True)
            rust.write_text("/// Child.present\nfn a() {}\n"
                            "/// Child.inherited\nfn b() {}\n"
                            "/// Child.missing\nfn c() {}\n"
                            "/// Child.tick\nfn d() {}\n"
                            "/// Child.sourceOnly\nfn e() {}\n", encoding="utf-8")
            jar = root / "game.jar"
            with zipfile.ZipFile(jar, "w") as archive:
                archive.writestr("net/minecraft/test/Parent.class", class_bytes(
                    "net/minecraft/test/Parent", "java/lang/Object", fields=("inherited",), methods=("tick",)))
                archive.writestr("net/minecraft/test/Child.class", class_bytes(
                    "net/minecraft/test/Child", "net/minecraft/test/Parent", fields=("present",)))
            sources = root / "sources"
            parent = sources / "net/minecraft/test/Parent.java"
            parent.parent.mkdir(parents=True)
            parent.write_text("package net.minecraft.test;\npublic class Parent {\n int inherited;\n void tick() {}\n}\n",
                              encoding="utf-8")
            out = root / "output"
            with mock.patch.multiple(port_ledger, ROOT=root, OUT=out, LEDGER=out / "ledger.json",
                                     MAP_DIR=root / "maps", ORACLE_DIR=root / "oracles",
                                     ProcessPoolExecutor=ThreadPoolExecutor), \
                    mock.patch.object(port_ledger, "rust_files", return_value=["crates/example/src/lib.rs"]):
                for source_roots in ([], [str(sources)]):
                    with self.subTest(source_roots=source_roots):
                        result = port_ledger.build(source_roots, [str(jar)], 1)
                        stale = {g["cite"] for g in result["gaps"] if g["kind"] == "stale"}
                        self.assertIn("Child.missing", stale)
                        self.assertNotIn("Child.present", stale)
                        self.assertNotIn("Child.inherited", stale)
                        self.assertNotIn("Child.tick", stale)
                        self.assertIn("Child.sourceOnly", stale)
                        self.assertEqual(json.loads((out / "ledger.json").read_text())["sources"], source_roots)
                child = sources / "net/minecraft/test/Child.java"
                child.write_text("package net.minecraft.test;\npublic class Child extends Parent {\n"
                                 " int present;\n int sourceOnly;\n void tick() {}\n}\n", encoding="utf-8")
                for jars in ([str(jar)], []):
                    with self.subTest(jars=jars):
                        result = port_ledger.build([str(sources)], jars, 1)
                        stale = {g["cite"] for g in result["gaps"] if g["kind"] == "stale"}
                        self.assertNotIn("Child.present", stale)
                        self.assertNotIn("Child.sourceOnly", stale)
                        self.assertNotIn("Child.tick", stale)
                        self.assertIn("Child.missing", stale)


class PortLedgerParsedStoreTests(unittest.TestCase):
    """A rebuild parses only the files whose content changed, and gives what a build from nothing gives."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.files = ["crates/example/src/a.rs", "crates/example/src/b.rs"]
        self.write(self.files[0], "/// Thing.tick\nfn tick() { helper(); }\n")
        self.write(self.files[1], "fn helper() {}\n")
        self.write("sources/net/minecraft/test/Thing.java",
                   "package net.minecraft.test;\n"
                   "public class Thing { void tick() { int a = 1; } void other() { int b = 2; } }\n")

    def write(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def build(self, out="output", before_parse=lambda path: None):
        """The ledger, and the Rust files this build parsed."""
        read = []
        parse = port_ledger.parse_rust

        def parse_rust(path):
            read.append(path)
            before_parse(path)
            return parse(path)

        out = self.root / out
        with mock.patch.multiple(port_ledger, ROOT=self.root, OUT=out, LEDGER=out / "ledger.json",
                                 MAP_DIR=self.root / "maps", ORACLE_DIR=self.root / "oracles",
                                 ProcessPoolExecutor=ThreadPoolExecutor, parse_rust=parse_rust), \
                mock.patch.object(port_ledger, "rust_files", return_value=list(self.files)), \
                contextlib.redirect_stdout(io.StringIO()):
            port_ledger.build([str(self.root / "sources")], [], 1)
        return json.loads((out / "ledger.json").read_text()), read

    def test_only_changed_files_are_parsed_again(self):
        first, read = self.build()
        self.assertEqual(read, self.files)
        again, read = self.build()
        self.assertEqual((again, read), (first, []))
        self.write(self.files[1], "\n\n/// Thing.other\nfn other() {}\n")
        changed, read = self.build()
        self.assertEqual(read, [self.files[1]])
        self.assertIn("net/minecraft/test/Thing#other", changed["ported"])
        self.assertEqual(changed, self.build("fresh")[0])

    def test_a_failed_parse_is_retried_after_the_file_is_readable_again(self):
        with mock.patch.object(port_ledger, "parse_java", return_value=port_ledger.ParseFailure()):
            failed, _ = self.build()
        retry, read = self.build()
        self.assertEqual(read, [])  # Rust stayed warm. The Java file had to be parsed again.
        self.assertEqual(retry, self.build("fresh")[0])
        self.assertNotEqual(failed, retry)

    def test_removed_and_renamed_files_leave_nothing_behind(self):
        self.build()
        self.files = ["crates/example/tests/a.rs"]
        self.write(self.files[0], (self.root / "crates/example/src/a.rs").read_text())
        moved, read = self.build()
        self.assertEqual(read, self.files)  # the same text under another path is another result
        self.assertEqual({fn["file"] for fn in moved["fns"]}, set(self.files))
        self.assertEqual(moved, self.build("fresh")[0])

    def test_a_file_saved_during_the_build_is_not_kept_under_its_old_content(self):
        before = (self.root / self.files[1]).read_text()

        def save(path):
            if path == self.files[1]:
                self.write(path, "/// Thing.other\nfn other() {}\n")

        self.build(before_parse=save)
        self.write(self.files[1], before)
        again, read = self.build()
        self.assertEqual(read, [self.files[1]])
        self.assertEqual(again, self.build("fresh")[0])

    def test_a_store_that_cannot_be_replaced_does_not_stop_the_build(self):
        with mock.patch.object(port_ledger.os, "replace", side_effect=PermissionError("in use")), \
                contextlib.redirect_stderr(io.StringIO()) as errors:
            built, _ = self.build()
        self.assertIn("in use", errors.getvalue())
        self.assertEqual(list((self.root / "output/parsed").iterdir()), [])
        self.assertEqual(built, self.build("fresh")[0])

    def test_a_damaged_store_or_another_parser_starts_over(self):
        first, _ = self.build()
        store = self.root / "output/parsed/rust.pickle"
        intact = store.read_bytes()
        too_long = bytearray(intact)
        too_long[10] |= 0x80  # a frame length no file can have: OverflowError
        for damaged in (intact[:40], bytes(too_long), b"", b"not a pickle"):
            with self.subTest(damaged=damaged[:12]):
                store.write_bytes(damaged)
                self.assertEqual(self.build(), (first, self.files))
        with mock.patch.object(port_ledger, "parser_digest", return_value=["another"]):
            self.assertEqual(self.build(), (first, self.files))


class PortLedgerStaleScanTests(unittest.TestCase):
    """A citation is stale only when its own vanilla class and all its supertypes lack the method."""

    SOURCES = {
        "net/minecraft/test/SimplexNoise.java":
            "package net.minecraft.test;\n"
            "public class SimplexNoise { public double get(double x, double y) { return 0.0; } }\n",
        "net/minecraft/test/AbstractScrollArea.java":
            "package net.minecraft.test;\n"
            "public abstract class AbstractScrollArea { public void updateScrolling() {} }\n",
        "net/minecraft/test/AbstractSelectionList.java":
            "package net.minecraft.test;\n"
            "public abstract class AbstractSelectionList<E extends AbstractSelectionList.Entry<E>>\n"
            "   extends AbstractScrollArea { public static class Entry<E> {} }\n",
        "net/minecraft/test/Base.java":
            "package net.minecraft.test;\npublic class Base { public void inherited() {} }\n",
        "net/minecraft/test/Middle.java":
            "package net.minecraft.test;\npublic class Middle extends Base { }\n",
        "net/minecraft/test/Leaf.java":
            "package net.minecraft.test;\npublic class Leaf extends Middle { }\n",
        "net/minecraft/test/QualifiedLeaf.java":
            "package net.minecraft.test;\npublic class QualifiedLeaf extends net.minecraft.test.Base { }\n",
        "net/minecraft/test/Level.java":
            "package net.minecraft.test;\npublic abstract class Level implements LevelAccessor, AutoCloseable { }\n",
        "net/minecraft/test/LevelAccessor.java":
            "package net.minecraft.test;\n"
            "public interface LevelAccessor extends CollisionGetter, EntityGetter { }\n",
        "net/minecraft/test/CollisionGetter.java":
            "package net.minecraft.test;\n"
            "public interface CollisionGetter { default void getBlockCollisions() {} }\n",
        "net/minecraft/test/EntityGetter.java":
            "package net.minecraft.test;\n"
            "public interface EntityGetter { default void getEntitiesOfClass() {} }\n",
        "net/minecraft/world/level/gameevent/vibrations/VibrationSystem.java":
            "package net.minecraft.world.level.gameevent.vibrations;\n"
            "public interface VibrationSystem { class Listener { boolean present() { return false; } } }\n",
        **{f"net/minecraft/test/Chain{depth}.java":
            f"package net.minecraft.test;\npublic class Chain{depth}"
            + (f" extends Chain{depth + 1}" if depth < 14 else "")
            + (" { public void deep() {} }\n" if depth == 14 else " { }\n")
            for depth in range(15)},
    }
    RUST = (
        "/// Math.max for the bounds.\nfn a() {}\n"
        "/// Ranges.margins for the viewport.\nfn b() {}\n"
        "/// SimplexNoise.getValue, which 1.21 had; 26.3 spells it get.\nfn c() {}\n"
        "/// VibrationSystem.Listener.isOccluded for the allay.\nfn d() {}\n"
        "/// VibrationSystem.Listener.present does exist.\nfn e() {}\n"
        "/// AbstractSelectionList.updateScrolling, through the generic superclass.\nfn f() {}\n"
        "/// Leaf.inherited, from Base through Middle.\nfn g() {}\n"
        "/// Level.getBlockCollisions, through LevelAccessor to CollisionGetter.\nfn h() {}\n"
        "/// Level.getEntitiesOfClass, through the second superinterface.\nfn i() {}\n"
        "/// QualifiedLeaf.inherited, through a fully qualified superclass.\nfn j() {}\n"
        "/// Chain0.deep, from the deepest supertype in a long chain.\nfn k() {}\n"
    )

    def test_only_a_known_vanilla_class_makes_a_citation_stale(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sources = root / "sources"
            for rel, text in self.SOURCES.items():
                source = sources / rel
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_text(text, encoding="utf-8")
            rust = root / "crates/example/src/lib.rs"
            rust.parent.mkdir(parents=True)
            rust.write_text(self.RUST, encoding="utf-8")
            out = root / "output"
            with mock.patch.multiple(port_ledger, ROOT=root, OUT=out, LEDGER=out / "ledger.json",
                                     MAP_DIR=root / "maps", ORACLE_DIR=root / "oracles",
                                     ProcessPoolExecutor=ThreadPoolExecutor), \
                    mock.patch.object(port_ledger, "rust_files", return_value=["crates/example/src/lib.rs"]):
                result = port_ledger.build([str(sources)], [], 1)
                stale = {g["cite"] for g in result["gaps"] if g["kind"] == "stale"}
                # Math (JDK) and Ranges (Horizon) are not vanilla classes, and every inherited method
                # is found through its supertypes; only the rename and the nested-class miss are stale.
                self.assertEqual(stale, {"SimplexNoise.getValue", "VibrationSystem.Listener.isOccluded"})


class PortLedgerCliTests(unittest.TestCase):
    """--json is read the same before or after the query's name (port_ledger.py's docstring)."""

    # A ledger with one class, enough for `where` to answer without a built ledger.
    LEDGER = {
        "classes": {"net/minecraft/world/Foo": {"file": "net/minecraft/world/Foo.java", "name": "Foo"}},
        "methods": {"net/minecraft/world/Foo#tick": {
            "class": "net/minecraft/world/Foo", "name": "tick", "file": "net/minecraft/world/Foo.java",
            "lines": [[10, 20]], "callees": [], "client": False}},
        "class_cites": {}, "ported": {}, "mentioned": {}, "inferred": {},
    }

    def run_cli(self, out_dir, *args):
        env = dict(os.environ, PORT_LEDGER_OUT=str(out_dir))
        return subprocess.run([sys.executable, str(SCRIPT), *args], capture_output=True, text=True, env=env)

    def test_json_flag_read_before_or_after_the_query(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "ledger.json").write_text(json.dumps(self.LEDGER), encoding="utf-8")
            for args, want_json in ((["where", "Foo", "--json"], True),
                                    (["--json", "where", "Foo"], True),
                                    (["where", "Foo"], False)):
                with self.subTest(args=args):
                    done = self.run_cli(tmp, *args)
                    self.assertNotIn("unrecognized arguments", done.stderr)
                    self.assertEqual(done.returncode, 0, done.stderr)
                    if want_json:
                        self.assertEqual(json.loads(done.stdout)[0]["path"], "net/minecraft/world/Foo")
                    else:
                        with self.assertRaises(json.JSONDecodeError):
                            json.loads(done.stdout)
                        self.assertIn("class: Foo", done.stdout)
            # The query's own help offers the flag, so it is where a reader looks for it.
            helped = self.run_cli(tmp, "where", "--help")
            self.assertEqual(helped.returncode, 0, helped.stderr)
            self.assertIn("--json", helped.stdout)

    def test_coverage_groups_a_shallow_package_whole(self):
        found, missing = "client/Minecraft", "client/Options"
        classes = (found, missing, "world/entity/Entity", "world/entity/Entity$RemovalReason",
                   "world/entity/animal/Sheep", "SharedConstants")
        methods = {f"net/minecraft/{c}#tick": {"class": f"net/minecraft/{c}", "name": "tick", "accessor": False,
                                               "abstract": False, "size": 40} for c in classes}
        ledger = {"methods": methods, "ported": {f"net/minecraft/{found}#tick": ["f"]}, "mentioned": {}, "inferred": {}}
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "ledger.json").write_text(json.dumps(ledger), encoding="utf-8")
            for depth, expected in (("2", {"client": 2, "world/entity": 3, "net/minecraft": 1}),
                                    ("3", {"client": 2, "world/entity": 2, "world/entity/animal": 1,
                                           "net/minecraft": 1})):
                with self.subTest(depth=depth):
                    done = self.run_cli(tmp, "coverage", "--depth", depth, "--json")
                    self.assertEqual(done.returncode, 0, done.stderr)
                    rows = {row["package"]: row for row in json.loads(done.stdout)}
                    self.assertEqual({name: row["total"] for name, row in rows.items()}, expected)
                    self.assertEqual(rows["client"]["found_pct"], 50.0)


class PortLedgerFixTests(unittest.TestCase):
    """Pure-Python regressions: inherited methods, untracked ports, lost methods and dotted names."""

    @staticmethod
    def ledger(classes=None, methods=None):
        return {
            "classes": classes or {}, "methods": methods or {}, "fns": {}, "gaps": [],
            "ported": {}, "mapped": {}, "mentioned": {}, "named": {}, "linked": {},
            "structural": {}, "inferred": {}, "skipped": {}, "absent": {}, "homes": {},
            "harness": {}, "callers": {}, "class_cites": {}, "file_class_cites": {},
        }

    @staticmethod
    def method(cls, name):
        return {"class": cls, "name": name, "file": cls + ".java",
                "lines": [[10, 20]], "callees": [], "client": False, "size": 20}

    def test_where_finds_method_declared_on_a_supertype(self):
        parent, middle, child = ("net/minecraft/test/" + n for n in ("Parent", "Middle", "Child"))
        led = self.ledger(
            classes={child: {"file": "Child.java", "extends": [middle]},
                     middle: {"file": "Middle.java", "extends": [parent]},
                     parent: {"file": "Parent.java", "extends": []}},
            methods={parent + "#inherited": self.method(parent, "inherited"),
                     parent + "#deep": self.method(parent, "deep")},
        )
        for query, want in (("Child.inherited", "Parent.inherited"), ("Child.deep", "Parent.deep")):
            with self.subTest(query=query), redirect_stdout(io.StringIO()) as out:
                port_ledger.cmd_where(led, query, True)
            self.assertEqual([v["vanilla"] for v in json.loads(out.getvalue())], [want])

    def test_match_classes_and_class_cmd_accept_dotted_fqns(self):
        outer = "net/minecraft/world/level/block/DispenserBlock"
        inner = outer + "$DispenseBehavior"
        led = self.ledger(
            classes={outer: {"file": "DispenserBlock.java"}, inner: {"file": "DispenserBlock.java"}},
            methods={outer + "#dispenseFrom": self.method(outer, "dispenseFrom")},
        )
        for query in ("DispenserBlock", outer.replace("/", "."), outer):
            with self.subTest(query=query):
                self.assertEqual(port_ledger.match_classes(led, query), [outer])
        self.assertEqual(port_ledger.match_classes(led, inner.replace("/", ".").replace("$", ".")), [inner])
        with redirect_stdout(io.StringIO()) as out:
            port_ledger.cmd_class(led, outer.replace("/", "."), True)
        self.assertEqual(json.loads(out.getvalue())[0]["class"], "DispenserBlock")

    def test_map_check_accepts_dotted_fqn(self):
        cls = "net/minecraft/world/level/block/DispenserBlock"
        led = self.ledger(classes={cls: {"file": "DispenserBlock.java"}})
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "verdicts.tsv"
            path.write_text("net.minecraft.world.level.block.DispenserBlock\tmissing\t\n", encoding="utf-8")
            with redirect_stdout(io.StringIO()) as out:
                port_ledger.cmd_map_check(led, [str(path)])
        self.assertIn("no problems", out.getvalue())

    def test_changed_ranges_includes_untracked_rust_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rust = root / "crates" / "newport.rs"
            rust.parent.mkdir(parents=True)
            rust.write_text("fn newport() {}\nfn second() {}\n", encoding="utf-8")
            replies = [subprocess.CompletedProcess([], 0, stdout="base\n", stderr=""),
                       subprocess.CompletedProcess([], 0, stdout="", stderr=""),
                       subprocess.CompletedProcess([], 0, stdout="crates/newport.rs\0", stderr="")]
            with mock.patch.object(port_ledger, "ROOT", root), \
                    mock.patch.object(port_ledger.subprocess, "run", side_effect=replies):
                mb, ranges = port_ledger.changed_ranges("main")
            self.assertEqual(mb, "base")
            self.assertEqual(ranges["crates/newport.rs"], [(1, 2)])

    def test_changed_ranges_keeps_utf8_paths_and_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tracked = "crates/example/src/caf\u00e9 part.rs"
            untracked = "crates/example/src/th\u00e9 part.rs"
            rust = root / tracked
            rust.parent.mkdir(parents=True)
            rust.write_text("pub fn entry() {}\n", encoding="utf-8")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            subprocess.run(["git", "add", "--", "crates"], cwd=root, check=True)
            subprocess.run(["git", "-c", "user.name=Ledger test", "-c", "user.email=test@example.test",
                            "commit", "--no-gpg-sign", "-qm", "Initial source"], cwd=root, check=True)
            rust.write_text("/// \u00dd\npub fn entry() {}\n", encoding="utf-8")
            (root / untracked).write_text("pub fn first() {}\npub fn second() {}\n", encoding="utf-8")

            mapping = root / "map.tsv"
            mapping.write_text(f"Example.entry\tport\t{tracked}::entry\n", encoding="utf-8")
            env = dict(os.environ, PORT_LEDGER_ROOT=str(root))
            script = (
                'import json; from tools import port_ledger as p; '
                'files = p.rust_files(); ranges = p.changed_ranges("HEAD")[1]; '
                'parsed = p.parse_rust(files[0]); '
                'mapped = p.check_port_map_rust([p.ROOT / "map.tsv"], jobs=1); '
                'print(json.dumps([files, ranges, parsed["file"], '
                '[f["name"] for f in parsed["fns"]], mapped["errors"]]))'
            )
            # Preserve the C-locale test even when the new path fixture contains Unicode.
            locales = ([{"PYTHONUTF8": "0"}] if os.name == "nt" else [
                {"PYTHONUTF8": "1"},
                {"PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0", "LC_ALL": "C"},
            ])
            for locale in locales:
                with self.subTest(locale=locale):
                    done = subprocess.run([sys.executable, "-c", script], cwd=SCRIPT.parents[1],
                                          env=dict(env, **locale), capture_output=True,
                                          encoding="utf-8", errors="replace")
                    self.assertEqual(done.returncode, 0, done.stderr)
                    self.assertEqual(json.loads(done.stdout), [
                        [tracked], {tracked: [[1, 1]], untracked: [[1, 2]]},
                        tracked, ["entry"], [],
                    ])

    def test_diff_ledgers_reports_removed_method(self):
        cls, k = "a/b/C", "a/b/C#m"
        old = self.ledger(classes={cls: {"file": "C.java"}}, methods={k: self.method(cls, "m")})
        old["ported"][k] = {}
        result = port_ledger.diff_ledgers(old, self.ledger())
        self.assertEqual(result["lost"], ["C.m: ported -> missing"])
        self.assertEqual(result["newly found"], [])


class PortLedgerMapRustCheckTests(unittest.TestCase):
    """Standalone `map-check --rust-only`: moved fns fail, repointed pass, baseline warns and only shrinks."""

    @staticmethod
    def run_rust_check(root, *args):
        env = dict(os.environ, PORT_LEDGER_ROOT=str(root), PORT_LEDGER_OUT=str(root / "no-ledger"))
        return subprocess.run(
            [sys.executable, str(SCRIPT), "map-check", "--rust-only", *args],
            cwd=root, env=env, capture_output=True, text=True, timeout=60,
        )

    @staticmethod
    def track_sources(root):
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        subprocess.run(["git", "add", "--", "crates"], cwd=root, check=True)

    def test_whole_map_requires_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "tools/port_map"
            for case in ("missing", "empty", "comments"):
                if case == "empty":
                    folder.mkdir(parents=True)
                if case == "comments":
                    (folder / "batch.tsv").write_text("# no rows\n")
                with self.subTest(case=case):
                    result = self.run_rust_check(root, "--json")
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertTrue(json.loads(result.stdout)["errors"])

    def test_only_tracked_production_definitions_count(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            rs = root / "crates/demo/src/lib.rs"
            rs.parent.mkdir(parents=True)
            rs.write_text("""
                #[cfg(test)] pub fn single() {}
                #[cfg(any())] mod disabled { fn hidden() {} }
                mod hidden { #![cfg(test)] use super::*; fn helper_only() {} }
                macro_rules! generate { () => { fn generated() {} } }
                mod inner { pub fn real() { fn nested() {} } }
                #[test] fn unit() {}
                impl Widget { #[cfg(test)] fn helper(&self) {} }
                #[cfg(all(test, unix))] pub fn compound_test() {}
                #[cfg(all(false, unix))] pub fn compound_false() {}
                #[cfg(any(false, all(test, unix)))] pub fn compound_nested() {}
                mod compound_hidden { #![cfg(all(test, unix))] use super::*; fn compound_helper_only() {} }
                impl Widget { #[cfg(all(test, unix))] fn compound_method(&self) {} }
                #[cfg(test,)] pub fn trailing_comma() {}
                #[cfg(any(),)] mod trailing_empty { fn trailing_hidden() {} }
                mod trailing_inner { #![cfg(test,)] use super::*; fn trailing_helper() {} }
                #[cfg(any(test, unix))] pub fn kept_any() {}
                #[cfg(not(test))] pub fn kept_not() {}
                #[cfg(all(not(test), unix))] pub fn kept_all_not() {}
                #[cfg(not(any(test, unix)))] pub fn kept_not_any() {}
                #[cfg(all(feature = "a", not(feature = "b")))] pub fn kept_features() {}
                mod kept_inner_mod { #![cfg(any(test, unix))] pub fn kept_inner() {} }
                #[cfg(unix)] #[cfg(not(unix))] pub fn stacked_conflict() {}
                #[cfg(unix)] mod stacked_outer { #[cfg(not(unix))] pub fn stacked_nested() {} }
                mod stacked_inner { #![cfg(unix)] #![cfg(not(unix))] pub fn stacked_inner_fn() {} }
                mod stacked_inner2 { #![cfg(unix)] use super::*; #![cfg(not(unix))] pub fn stacked_inner2_fn() {} }
                mod inner_outer { #![cfg(unix)] #[cfg(not(unix))] pub fn inner_outer_fn() {} }
                #[cfg(all(mode = "a", not(mode = "\\x61")))] pub fn escaped_equal() {}
                #[cfg(unix)] #[cfg(not(windows))] pub fn stacked_kept() {}
                #[cfg(all(mode = r"\\x61", not(mode = "\\x61")))] pub fn raw_escaped_kept() {}
                #[cfg(unix)] mod kept_outer { #[cfg(not(windows))] pub fn nested_kept() {} }
            """)
            tautologies = ",".join(f"any(x{i},not(x{i}))" for i in range(17))
            flat = ",".join(f"x{i}" for i in range(1100))
            with rs.open("a") as f:
                f.write(f"#[cfg(all({tautologies},all(z,not(z))))] pub fn tautology_contradiction() {{}}\n")
                f.write(f"#[cfg(all({flat}))] pub fn flat_many_atoms() {{}}\n")
            self.track_sources(root)
            paths = ["../outside.rs", "crates/loose.rs", "crates/file.txt"]
            for name in paths:
                (root / name).write_text("fn fake() {}")
            tsv = root / "tools/port_map/batch.tsv"
            tsv.parent.mkdir(parents=True)
            names = ["single", "hidden", "generated", "nested", "unit", "helper", "helper_only",
                     "compound_test", "compound_false", "compound_nested", "compound_helper_only",
                     "compound_method", "trailing_comma", "trailing_hidden", "trailing_helper",
                     "stacked_conflict", "stacked_nested", "stacked_inner_fn", "stacked_inner2_fn",
                     "inner_outer_fn", "escaped_equal", "tautology_contradiction"]
            kept = ["real", "kept_any", "kept_not", "kept_all_not", "kept_not_any", "kept_features",
                    "kept_inner", "stacked_kept", "raw_escaped_kept", "nested_kept", "flat_many_atoms"]
            tsv.write_text("".join(f"Foo.{name}\tport\tcrates/demo/src/lib.rs::{name}\n" for name in names + kept)
                           + "".join(f"Foo.fake{i}\tinline\t{path}::fake\n" for i, path in enumerate(paths))
                           + "Foo\thome\tcrates/demo/src/lib.rs, ../outside.rs\n")
            result = self.run_rust_check(root, "--json")
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertCountEqual([e["vanilla"] for e in json.loads(result.stdout)["errors"]],
                                  [f"Foo.{name}" for name in names] + ["Foo.fake0", "Foo.fake1", "Foo.fake2", "Foo"])

    def test_cfg_search_is_bounded_and_conservative(self):
        # Pigeonhole predicates: unsatisfiable, but the larger one exhausts the
        # search budget, which must keep the item rather than disable it or stall.
        def pigeonhole(pigeons, holes):
            clauses = [f"any({','.join(f'p{p}_{h}' for h in range(holes))})" for p in range(pigeons)]
            clauses += [f"any(not(p{p}_{h}),not(p{q}_{h}))"
                        for h in range(holes) for p in range(pigeons) for q in range(p + 1, pigeons)]
            return "all(" + ",".join(clauses) + ")"

        self.assertTrue(port_ledger._cfg_never_in_production(pigeonhole(5, 4)))
        self.assertFalse(port_ledger._cfg_never_in_production(pigeonhole(8, 7)))
        # Deep nesting is rejected conservatively instead of recursing.
        self.assertFalse(port_ledger._cfg_never_in_production("not(" * 5000 + "test" + ")" * 5000))

    def test_conflicting_verdicts_across_batches_fail(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "tools/port_map"
            folder.mkdir(parents=True)
            (folder / "a.tsv").write_text("Foo.f\tskip:other\n")
            (folder / "b.tsv").write_text("Foo.f\tmissing\n")
            result = self.run_rust_check(root)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("a.tsv:1", result.stderr)
            self.assertIn("b.tsv:1", result.stderr)

    def test_moved_function_fails_and_repointed_passes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            old_rs = root / "crates/demo/src/old.rs"
            new_rs = root / "crates/demo/src/new.rs"
            old_rs.parent.mkdir(parents=True)
            old_rs.write_text("pub fn still_here() {}\n", encoding="utf-8")
            new_rs.write_text(
                "pub struct Widget;\n"
                "#[allow(dead_code)]\n"
                "impl Widget {\n"
                "    pub fn moved_fn(&self) {}\n"
                "}\n"
                "pub trait WidgetExt {\n"
                "    fn ext_fn(&self);\n"
                "}\n"
                "impl WidgetExt for Widget {\n"
                "    fn ext_fn(&self) {}\n"
                "}\n",
                encoding="utf-8",
            )
            tsv = root / "tools/port_map/batch.tsv"
            tsv.parent.mkdir(parents=True)
            tsv.write_text("Foo.bar\tport\tcrates/demo/src/old.rs::Widget::moved_fn\tredirect\n", encoding="utf-8")

            self.track_sources(root)
            failed = self.run_rust_check(root)
            self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
            self.assertIn("no fn moved_fn in crates/demo/src/old.rs", failed.stderr)

            # Wrong owner on the new file also fails.
            tsv.write_text("Foo.bar\tport\tcrates/demo/src/new.rs::Wrong::moved_fn\tredirect\n", encoding="utf-8")
            wrong_owner = self.run_rust_check(root)
            self.assertEqual(wrong_owner.returncode, 1, wrong_owner.stdout + wrong_owner.stderr)
            self.assertIn("no fn Wrong::moved_fn", wrong_owner.stderr)

            # Repointed to the defining file (with impl type, trait name, or omitted owner) passes.
            tsv.write_text(
                "Foo.bar\tport\tcrates/demo/src/new.rs::Widget::moved_fn\timpl type\n"
                "Foo.baz\tinline\tcrates/demo/src/new.rs::moved_fn\tomitted owner\n"
                "Foo.ext\tport\tcrates/demo/src/new.rs::WidgetExt::ext_fn\ttrait owner\n"
                "Foo\thome\tcrates/demo/src/new.rs\thome file\n",
                encoding="utf-8",
            )
            passed = self.run_rust_check(root)
            self.assertEqual(passed.returncode, 0, passed.stdout + passed.stderr)
            self.assertIn("0 errors", passed.stdout)

    def test_baseline_row_warns_and_stale_baseline_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rs = root / "crates/demo/src/lib.rs"
            rs.parent.mkdir(parents=True)
            rs.write_text("pub fn real_fn() {}\n", encoding="utf-8")
            tsv = root / "tools/port_map/batch.tsv"
            tsv.parent.mkdir(parents=True)
            tsv.write_text("Foo.moved\tport\tcrates/demo/src/lib.rs::gone_fn\tstale\n", encoding="utf-8")
            baseline = root / "tools/port_map/known-stale.txt"
            baseline.write_text("tools/port_map/batch.tsv\tFoo.moved\tcrates/demo/src/lib.rs::gone_fn\n", encoding="utf-8")

            self.track_sources(root)
            warned = self.run_rust_check(root)
            self.assertEqual(warned.returncode, 0, warned.stdout + warned.stderr)
            self.assertIn("warning:", warned.stderr)
            self.assertIn("1 known-stale warnings", warned.stdout)

            # Once the row is fixed, the baseline entry is stale and fails so the list only shrinks.
            rs.write_text("pub fn real_fn() {}\npub fn gone_fn() {}\n", encoding="utf-8")
            stale = self.run_rust_check(root)
            self.assertEqual(stale.returncode, 1, stale.stdout + stale.stderr)
            self.assertIn("stale baseline entry", stale.stderr)

    def test_repo_port_map_passes_rust_only_check(self):
        repo_root = Path(port_ledger.__file__).resolve().parents[1]
        done = self.run_rust_check(repo_root)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
