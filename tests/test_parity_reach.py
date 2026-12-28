"""tools/parity_reach.py: which workspace sources a harness's probe can reach."""
from pathlib import Path
import tempfile
import textwrap
import unittest

from tools import parity, parity_reach

PROBE = [["example", "world_probe", "release", ["-p", "a"], True]]


def workspace(root, files):
    for path, text in files.items():
        (root / path).parent.mkdir(parents=True, exist_ok=True)
        (root / path).write_text(textwrap.dedent(text), encoding="utf-8")


class ReachTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.root = Path(self.directory.name)
        workspace(self.root, {
            "crates/a/Cargo.toml": '[package]\nname = "a"\n\n[[example]]\nname = "world_probe"\npath = "examples/probe/main.rs"\n',
            "crates/a/src/lib.rs": """
                pub mod used;
                pub mod unused;
                mod methods;
                mod display;
                mod table;
                #[cfg(test)]
                mod tests;
            """,
            "crates/a/src/used.rs": """
                pub struct Thing;
                pub fn helper() -> u32 { 1 }
            """,
            # Same names as used.rs, but nothing names this module.
            "crates/a/src/unused.rs": "pub struct Thing;\npub fn helper() -> u32 { 2 }\n",
            "crates/a/src/methods.rs": """
                use crate::used::Thing;
                impl Thing {
                    pub fn method(&self) -> u32 { 3 }
                    pub fn never_called(&self) -> u32 { 4 }
                }
            """,
            "crates/a/src/display.rs": """
                impl std::fmt::Display for crate::used::Thing {
                    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { write!(f, "thing") }
                }
            """,
            "crates/a/src/table.rs": """
                macro_rules! table { () => { pub struct Table; }; }
                table!();
            """,
            "crates/a/src/tests.rs": "use crate::used::Thing;\nimpl Thing { pub fn method_in_tests(&self) {} }\n",
            "crates/a/examples/probe/main.rs": "mod dispatch;\nmod p;\n",
            "crates/a/examples/probe/dispatch.rs": "pub fn args() {}\n",
            "crates/a/examples/probe/p.rs": """
                use a::used::{helper, Thing};
                pub fn main() { println!("{} {} {}", helper(), Thing.method(), Thing); }
            """,
        })
        self.dependencies = sorted(path.relative_to(self.root).as_posix() for path in self.root.rglob("*") if path.is_file())
        self.dependencies.remove("crates/a/examples/probe/main.rs")  # parity.only_probes_run leaves it out

    def tearDown(self):
        self.directory.cleanup()

    def narrowed(self, changed=(), artifacts=PROBE):
        graph = parity_reach.SourceGraph(self.root, parity.rust_code)
        return parity_reach.narrow(self.dependencies, artifacts, graph, set(changed))

    def test_keeps_what_the_probe_reaches(self):
        kept = {path for path, (whole, _) in self.narrowed().items() if whole}
        self.assertIn("crates/a/src/used.rs", kept)
        self.assertIn("crates/a/src/methods.rs", kept)  # Thing.method()
        self.assertIn("crates/a/src/display.rs", kept)  # std's Display for a reached type
        self.assertIn("crates/a/Cargo.toml", kept)
        self.assertNotIn("crates/a/src/unused.rs", kept)  # its names match, but nothing names its module
        self.assertNotIn("crates/a/src/table.rs", kept)
        self.assertNotIn("crates/a/src/tests.rs", kept)  # compiled into tests only

    def test_module_parents_count_through_their_declarations(self):
        self.assertEqual(self.narrowed()["crates/a/src/lib.rs"], (False, {"used", "methods", "display"}))
        text = (self.root / "crates/a/src/lib.rs").read_text()
        self.assertEqual(parity_reach.declarations(text, {"used"}, False), "pub mod used;")
        self.assertEqual(parity_reach.declarations(text, {"tests"}, False), "#[cfg(test)]\nmod tests;")
        # Adding or dropping a module beside the reached ones changes neither view.
        other = text.replace("mod table;", "mod table2;\nmod more;")
        self.assertEqual(parity_reach.declarations(other, {"used"}, False), "pub mod used;")
        self.assertEqual(parity_reach.declarations(other, {"used"}, True), parity_reach.declarations(text, {"used"}, True))
        self.assertNotEqual(parity_reach.declarations(text + "pub fn f() {}\n", {"used"}, True),
                            parity_reach.declarations(text, {"used"}, True))

    def test_an_attribute_spanning_lines_or_separated_from_its_module_still_counts(self):
        # Dropping such an attribute changes the declaration, in both views: it is not lost on the way to `mod`.
        for text in ("#[cfg(\n    test)]\nmod used;\n", "#[cfg(test)]\n// a note\nmod used;\n",
                     "#[cfg(test)]\n\nmod used;\n", "#[cfg(test)]\n/* a note\n   spanning lines */\nmod used;\n"):
            with self.subTest(text=text):
                self.assertIn("#[cfg(", parity_reach.declarations(text, {"used"}, False))
                self.assertNotEqual(parity_reach.declarations(text, {"used"}, False),
                                    parity_reach.declarations("mod used;\n", {"used"}, False))
                self.assertNotEqual(parity_reach.declarations(text, {"used"}, True),
                                    parity_reach.declarations("mod used;\n", {"used"}, True))
        # Another module's multiline attribute still goes with its declaration, and a comment above it stays.
        text = "// a note\n#[cfg(\n    test)]\nmod other;\npub fn f() {}\n"
        self.assertEqual(parity_reach.declarations(text, {"used"}, True), "// a note\npub fn f() {}")

    def test_a_parse_from_an_older_parser_is_not_reused(self):
        # Entries keyed by content alone, as before PARSE_VERSION, miss: the file is parsed again. What the
        # current parser saves is keyed by its version and reused.
        import hashlib
        text = (self.root / "crates/a/src/lib.rs").read_text()
        stale = {"declarations": [], "items": [], "glob": False, "file_names": []}
        graph = parity_reach.SourceGraph(self.root, parity.rust_code,
                                         {hashlib.sha256(text.encode()).hexdigest(): stale})
        self.assertIn(["used", [], None, False], graph.parse("crates/a/src/lib.rs")["declarations"])
        saved = graph.saved_cache()
        self.assertTrue(saved and all(key.startswith(f"v{parity_reach.PARSE_VERSION}:") for key in saved))
        calls = []
        def counting(text):
            calls.append(text)
            return parity.rust_code(text)
        again = parity_reach.SourceGraph(self.root, counting, saved)
        self.assertIn(["used", [], None, False], again.parse("crates/a/src/lib.rs")["declarations"])
        self.assertEqual(calls, [], "a current-version entry is reused, not parsed again")

    def test_code_after_a_comment_or_attribute_on_its_line_still_counts(self):
        # A comment or attribute closing on a line doesn't swallow the code after it, and delimiters or brackets
        # inside a comment open nothing: the item (and the attribute above it) stays in the view, so changing the
        # attribute counts, while another module's declaration after it still goes.
        view = parity_reach.declarations
        for text, names, keep_rest, present, absent in (
                ('#[cfg(feature = "x")]\n/* note */ pub fn helper() {}\nmod tests;\n', set(), True,
                 ('#[cfg(feature = "x")]', "pub fn helper"), ("mod tests",)),
                ("#[repr(u8)]\n/* layout */ pub enum Kind { A }\nmod other;\n", set(), True,
                 ("#[repr(u8)]", "pub enum Kind"), ("mod other",)),
                ("#[allow(dead_code)] // [\npub mod used;\n// ]\nmod other;\n", {"used"}, False,
                 ("#[allow(dead_code)]", "pub mod used;"), ("mod other",)),
                ('#[path = "a.rs"] mod foo;\nfn x() {}\n', {"foo"}, False,
                 ('#[path = "a.rs"] mod foo;',), ("fn x",)),
                ('#[path = "a.rs"] mod foo;\nfn x() {}\n', set(), True,
                 ("fn x() {}",), ("mod foo", "a.rs")),
                ("#[cfg(test)]\n/* a note\n   spanning lines */ mod used;\n", {"used"}, False,
                 ("#[cfg(test)]", "mod used;"), ()),
                ("#[cfg(\n    // ]\n    test)]\nmod used;\n", {"used"}, False,
                 ("#[cfg(", "mod used;"), ()),
                ("/* outer /* inner */ still a comment */ mod used;\n", {"used"}, False,
                 ("mod used;",), ()),
        ):
            with self.subTest(text=text):
                result = view(text, names, keep_rest)
                for wanted in present:
                    self.assertIn(wanted, result)
                for unwanted in absent:
                    self.assertNotIn(unwanted, result)
        # The delimiter in a line comment opens no block comment over the declaration after it.
        self.assertEqual(view("/* note */ // /*\nmod used;\n", {"used"}, False), "mod used;")
        # Changing such an attribute is a change to the view, not invisible beside the declaration it belongs to.
        self.assertNotEqual(view('#[cfg(feature = "x")]\n/* note */ pub fn helper() {}\nmod tests;\n', set(), True),
                            view('#[cfg(not(feature = "x"))]\n/* note */ pub fn helper() {}\nmod tests;\n', set(), True))
        self.assertNotEqual(view('#[path = "a.rs"] mod foo;\nfn x() {}\n', {"foo"}, False),
                            view('#[path = "b.rs"] mod foo;\nfn x() {}\n', {"foo"}, False))

    def test_a_cached_parse_does_not_carry_requires_into_another_workspace(self):
        # requires is computed from the workspace's crate and module names, so it isn't part of the cached parse:
        # the same file bytes in a workspace without crate b need nothing for b::Tr, cache or no cache.
        import shutil
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            workspace(root, {
                "crates/a/Cargo.toml": '[package]\nname = "a"\n',
                "crates/a/src/lib.rs": "pub struct Foo;\nimpl b::Tr for Foo {}\n",
                "crates/b/Cargo.toml": '[package]\nname = "b"\n',
                "crates/b/src/lib.rs": "pub trait Tr {}\n",
            })
            def requirement(graph):
                items = graph.parse("crates/a/src/lib.rs")["items"]
                index, item = next((index, item) for index, item in enumerate(items) if item["kind"] == "impl")
                return graph.requirement("crates/a/src/lib.rs", index, item)
            graph = parity_reach.SourceGraph(root, parity.rust_code)
            self.assertEqual(requirement(graph), [[[], ["Tr"]], [["Foo"], []]])
            saved = graph.saved_cache()
            self.assertTrue(all("requires" not in item for entry in saved.values() for item in entry["items"]))
            shutil.rmtree(root / "crates/b")
            again = parity_reach.SourceGraph(root, parity.rust_code, saved)
            self.assertEqual(requirement(again), [[[], []], [["Foo"], []]])

    def test_a_new_file_counts_once_it_is_reached(self):
        (self.root / "crates/a/src/lib.rs").write_text("pub mod used;\nmod extra;\n")
        workspace(self.root, {"crates/a/src/extra.rs": "impl crate::used::Thing { pub fn method(&self) -> u32 { 5 } }\n"})
        self.assertIn("crates/a/src/extra.rs", self.narrowed(changed={"crates/a/src/extra.rs"}))

    def test_a_deleted_dependency_counts(self):
        (self.root / "crates/a/src/unused.rs").unlink()
        self.assertIn("crates/a/src/unused.rs", self.narrowed())

    def test_a_search_told_to_stop_still_keeps_the_file_it_stopped_at(self):
        graph = parity_reach.SourceGraph(self.root, parity.rust_code)
        kept = parity_reach.narrow(self.dependencies, PROBE, graph, {"crates/a/src/used.rs"}, {"crates/a/src/used.rs"})
        self.assertEqual(kept["crates/a/src/used.rs"], (True, set()))
        self.assertFalse(graph.results, "a partial search is not remembered")
        # A stop file outside the harness's sources doesn't end its search.
        full = parity_reach.narrow(self.dependencies, PROBE, graph, (), {"crates/b/src/lib.rs"})
        self.assertIn("crates/a/src/display.rs", full)
        self.assertTrue(graph.results)

    def test_a_module_moved_to_a_new_crate_counts_through_its_reexport(self):
        # used.rs moves to crate b after the harness was recorded; a re-exports it under its old path. Crate c is
        # a dependency nothing reached names: its items stay out even where their names match.
        (self.root / "crates/a/src/used.rs").unlink()
        workspace(self.root, {
            "crates/a/Cargo.toml": (self.root / "crates/a/Cargo.toml").read_text()
            + '\n[dependencies]\nb = { path = "../b" }\nc = { path = "../c" }\n',
            "crates/a/src/lib.rs": "pub use b::used;\npub mod unused;\nmod methods;\nmod display;\n",
            "crates/b/Cargo.toml": '[package]\nname = "b"\n',
            "crates/b/src/lib.rs": "pub mod used;\n",
            "crates/b/src/used.rs": "pub struct Thing;\npub fn helper() -> u32 { 1 }\n",
            "crates/c/Cargo.toml": '[package]\nname = "c"\n',
            "crates/c/src/lib.rs": "pub fn helper() -> u32 { 3 }\n",
        })
        changed = {"crates/b/src/used.rs", "crates/c/src/lib.rs"}
        self.assertEqual(parity_reach.unrecorded(self.root, self.dependencies, changed), changed)
        kept = self.narrowed(changed=changed)
        self.assertIn("crates/b/src/used.rs", kept)
        self.assertNotIn("crates/c/src/lib.rs", kept)

    def test_external_library_and_probe_roots_follow_the_manifest(self):
        workspace(self.root, {
            "crates/b/Cargo.toml": '[package]\nname = "b"\nautobins = false\nautoexamples = false\n'
            '[lib]\npath = "../a/src/shared.rs"\n'
            '[[example]]\nname = "client_probe"\npath = "../a/examples/probe/main.rs"\n',
            "crates/a/src/shared.rs": "pub mod used;\n",
            "crates/a/src/lib.rs": "pub fn game_only() {}\n",
            "crates/a/Cargo.toml": '[package]\nname = "a"\nautobins = false\nautoexamples = false\n',
            "crates/a/examples/probe/main.rs": "extern crate b as legacy;\nfn main() { legacy::used::helper(); }\n",
            "crates/b/src/main.rs": "compile_error!(\"disabled auto-bin\");\n",
            "crates/b/examples/ignored.rs": "compile_error!(\"disabled auto-example\");\n",
        })
        graph = parity_reach.SourceGraph(self.root, parity.rust_code)
        roots = parity_reach.crate_roots(self.root / "crates/b")
        self.assertIn((self.root / "crates/a/src/shared.rs").resolve(), roots)
        self.assertIn((self.root / "crates/a/examples/probe/main.rs").resolve(), roots)
        self.assertNotIn((self.root / "crates/b/src/main.rs").resolve(), roots)
        self.assertTrue(graph.is_library("crates/a/src/shared.rs"))
        self.assertEqual(graph.entries([["example", "client_probe", "dev", ["-p", "a"], True]],
                                       {"crates/a/examples/probe/main.rs"}), {"crates/a/examples/probe/main.rs"})
        reached = graph.reachable({"crates/a/examples/probe/main.rs"},
                                  {"crates/a/examples/probe/main.rs", "crates/a/src/shared.rs", "crates/a/src/used.rs"})
        self.assertIn("crates/a/src/used.rs", reached)
        self.assertEqual(graph.targets(self.root / "crates/b"),
                         {"client_probe": ("example", "crates/a/examples/probe/main.rs")})

    def test_old_broad_client_records_find_moved_ctl_and_probes(self):
        workspace(self.root, {
            "crates/horizon-client/Cargo.toml": '[package]\nname = "horizon-client"\nautobins = false\nautoexamples = false\n'
            '[[bin]]\nname = "horizon-client"\npath = "src/main.rs"\n',
            "crates/horizon-client/src/main.rs": "fn main() {}\n",
            "crates/horizon-client/src/bin/horizon-ctl.rs": "fn main() {}\n",
            "crates/horizon-client/examples/probe/main.rs": "fn main() {}\n",
            "crates/horizon-client-lib/Cargo.toml": '[package]\nname = "horizon-client-lib"\nautobins = false\nautoexamples = false\n'
            '[[bin]]\nname = "horizon-ctl"\npath = "../horizon-client/src/bin/horizon-ctl.rs"\n'
            '[[example]]\nname = "client_probe"\npath = "../horizon-client/examples/probe/main.rs"\n',
        })
        graph = parity_reach.SourceGraph(self.root, parity.rust_code)
        game, ctl, probe = ("crates/horizon-client/" + path for path in
                            ["src/main.rs", "src/bin/horizon-ctl.rs", "examples/probe/main.rs"])
        self.assertEqual(graph.entries([["bins", "", "dev", ["-p", "horizon-client"], False]], {game, ctl, probe}),
                         {game, ctl})
        self.assertEqual(graph.entries([["examples", "", "dev", ["-p", "horizon-client"], True]], {game, ctl, probe}),
                         {probe})

    def test_unknown_probes_keep_everything(self):
        self.assertEqual(set(self.narrowed(artifacts=[])), set(self.dependencies))
        self.assertEqual(set(self.narrowed(artifacts=[["example", "missing", "release", ["-p", "a"], True]])),
                         set(self.dependencies))


class ImplSubjectTests(unittest.TestCase):
    def test_return_arrow_in_bound_is_not_the_end_of_the_generics(self):
        # The '>' of `Fn() -> u8` must not close the angle-bracket depth: the whole `<...>` is the generic list.
        self.assertEqual(parity_reach.impl_subject("<T: Fn() -> u8> Trait for Foo"),
                         ({"T"}, " Trait for Foo"))
        # A higher-ranked bound and a where clause still parse the same way.
        self.assertEqual(parity_reach.impl_subject("<T, F: for<'a> Fn(&'a T) -> u8> MyTrait for Foo<T> where T: Copy"),
                         ({"T", "F"}, " MyTrait for Foo<T> "))
        # Simple impls are unchanged.
        self.assertEqual(parity_reach.impl_subject("<T> Trait for Foo"), ({"T"}, " Trait for Foo"))
        self.assertEqual(parity_reach.impl_subject("Trait for Foo"), (set(), "Trait for Foo"))


if __name__ == "__main__":
    unittest.main()
