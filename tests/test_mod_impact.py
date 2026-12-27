"""Registry-wide warnings for native mod API changes."""
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

from tools.ci import mod_impact as impact


def package(source):
    data = io.BytesIO()
    with zipfile.ZipFile(data, "w") as archive:
        archive.writestr("src/lib.rs", source)
    return data


class ModImpactTests(unittest.TestCase):
    def test_version_only_change_is_reported(self):
        before = {"hook:tick": {"hash": "same", "version": 1}}
        after = {"hook:tick": {"hash": "same", "version": 2}}
        self.assertEqual(impact.changes(before, after), {"hook:tick": "changed"})

    def test_lost_supertrait_matches_reached_from(self):
        before = {"trait:Host": {"hash": "same", "role": "call", "bounds": ["trait:Players"]}}
        after = {"trait:Host": {"hash": "same", "role": "call", "bounds": []}}
        data = package("host.player();")
        with zipfile.ZipFile(data, "a") as archive:
            archive.writestr("uses.json", json.dumps({"schema": 1, "entries": [
                {"id": "method:Players::player", "reached_from": ["trait:Host"]}]}))
        changed = impact.changes(before, after)
        self.assertEqual(changed, {"trait:Host": "supertrait changed"})
        self.assertEqual(impact.matches(data, changed), {"trait:Host"})

    def test_a_second_reason_is_not_hidden_by_a_field_change(self):
        reader = '{"schema":1,"entries":[{"id":"type:Screen","built":"none"}]}'
        data = package("fn draw(screen: &Screen) {}")
        changed = {"type:Screen": "fields changed; lost path or implementation"}
        self.assertEqual(impact.matches(data, changed), {"type:Screen"})
        with zipfile.ZipFile(data, "a") as archive:
            archive.writestr("uses.json", reader)
        self.assertEqual(impact.matches(data, changed), {"type:Screen"})

    def test_source_fallback_matches_tuple_constructors_and_values(self):
        changed = {"type:BlockStateId": "no longer constructible"}
        self.assertEqual(list(impact.source_matches("let x = BlockStateId(7);", changed)), ["type:BlockStateId"])
        self.assertEqual(list(impact.source_matches("values.map(BlockStateId);", changed)), ["type:BlockStateId"])
        self.assertEqual(list(impact.source_matches("fn read(x: BlockStateId) {}", changed)), [])

    def test_source_fallback_tells_a_constructor_value_from_a_type(self):
        for reason in ("no longer constructible", "fields changed"):
            changed = {"type:Id": reason}
            for source in ("let f = Id;", "let all = [Id];", "let all = [Id, Id];", "f(&[1], [Id]);", "return Id;",
                           "values.map(Id);", "let all = [Id; 4];", "f([Id; 4]);", "return [Id; 4];",
                           "Id::<u8>(1);", "Id::<Vec<u8>> { a: 1 };", "#[allow(dead_code)] let f = Id;",
                           "let f = api::Id;", "let f = ::api::v1::Id;", "values.map(api::Id);", "return api::Id;",
                           "let f = Id::<u8>;", "values.map(api::Id::<Vec<u8>>);", "let all = [api::Id, api::Id];",
                           "let all = [api::Id; 4];", "f(1, crate::api :: Id);",
                           "let r#use = Id;", "let x = (api::Id,);", "let x: (u8,) = (api::Id,);",
                           "m!{ use } let f = api::Id;", "const X: fn(u8) -> Id = Id;", "f( api::Id ::<u8> , 1);"):
                with self.subTest(reason=reason, source=source):
                    self.assertEqual(list(impact.source_matches(source, changed)), ["type:Id"])
            for source in ("fn f(x: &[Id]) {}", "fn f(x: &'a [Id]) {}", "fn f(x: &mut [Id]) {}", "let x: Box<[Id]> = y;",
                           "type Mine = Id;", "pub(crate) type Mine = Id;", "fn f(x: Id) {}",
                           "type Mine = [Id];", "type Mine = [Id; 4];", "#[allow(dead_code)] type Mine = Id;",
                           "let x: [Id; 4] = y;", "fn f(x: [Id; 4]) -> [Id; 4] { x }", "Id::<u8>::new();",
                           "fn f(x: &[api::Id]) {}", "let x: Box<[api::Id]> = y;", "type Mine = api::Id;",
                           "type Mine = [api::Id; 4];", "let x: [api::Id; 4] = y;", "let f = api::Id::NONE;",
                           "values.map(Id::new);", "values.map(Id::<u8>::new);", "let f = api::Id::<u8>::new;",
                           "let f = api::OtherId;", "use api::{a, Id, b};", "use api::{a, v1::Id, b};", "use{a, api::Id, b};",
                           "pub(crate) use ::api::{a, v1::{Id, b}, c as d};", "fn f(_: (api::Id,)) {}",
                           "fn f(_: (Id, u8)) -> (u8, Id) { x }", "pub struct Pair(api::Id, u8);",
                           "let x: (api::Id, u8) = y;", "let f = api::Id as fn(u8) -> api::Id;"):
                with self.subTest(reason=reason, source=source):
                    self.assertEqual(list(impact.source_matches(source, changed)), [])

    def test_ranges_and_tuple_structs_count_as_full_builds(self):
        changed = {"type:Screen": "fields changed"}
        for source in ("Screen { width: 0..10, height: h }", "let Screen { width: 0..10 } = s;", "Screen { width: ..10 }",
                       "Screen { width: 0.. }", "let x = Screen(7);", "let Screen(w) = s;", "Screen(0..10)", "Screen(..10)"):
            with self.subTest(source=source):
                self.assertEqual(list(impact.source_matches(source, changed)), ["type:Screen"])
        for source in ("Screen { width: 0..10, ..base }", "let Screen { width: 0..10, .. } = s;", "let Screen { .. } = s;",
                       "let Screen(w, ..) = s;", "let Screen(..) = s;", "let Screen(.., h) = s;"):
            with self.subTest(source=source):
                self.assertEqual(list(impact.source_matches(source, changed)), [])

    def test_long_sources_are_scanned_in_linear_time(self):
        # A quadratic scan of either takes minutes.
        changed = {"type:Id": "fields changed"}
        for source in (f"fn f(x: &Id) {{ let data = [{'0, ' * 200_000}]; }}", f"let Id {{ a: [{'0..1, ' * 100_000}], .. }} = x;",
                       f"fn f(x: &Id) {{ f({'a::' * 200_000}b); }}",
                       f"fn f(x: &Id) {{ m!{{ {'use ' * 200_000} }} }}", f"fn f(x: &Id) {{ m!{{ {'let ' * 200_000} }} }}",
                       f"let f = api::Id{' ' * 200_000}as fn(u8) -> api::Id;"):
            self.assertEqual(list(impact.source_matches(source, changed)), [])

    def test_only_full_literals_break_on_a_new_field(self):
        screen = {"hash": "type", "kind": "struct", "fields_hash": "old"}
        changes = impact.changes({"type:Screen": screen}, {"type:Screen": dict(screen, fields_hash="new")})
        self.assertEqual(impact.matches(package("Screen { width: w }"), changes), {"type:Screen"})
        self.assertFalse(impact.matches(package("Screen { width: w, ..base }"), changes))
        self.assertFalse(impact.matches(package("fn draw(screen: &Screen) {}"), changes))

    def test_removed_and_changed_but_not_added(self):
        before = {"hook:enter": {"hash": "a"}, "method:Host::draw": {"hash": "b"}}
        after = {"hook:leave": {"hash": "a"}, "method:Host::draw": {"hash": "c"}}
        changes = impact.changes(before, after)
        self.assertEqual(impact.matches(package("fn enter() { host.draw(); }"), changes), set(before))
        self.assertFalse(impact.matches(package('// enter\n let redraw = "draw";'), changes))

    def test_usage_table_distinguishes_same_named_methods_and_struct_reads(self):
        data = package("other.draw();")
        with zipfile.ZipFile(data, "a") as archive:
            archive.writestr("uses.json", '{"schema":1,"entries":[{"id":"method:Other::draw"},'
                                          '{"id":"type:Screen","built":"none"}]}')
        changed = {"method:Host::draw": "removed", "method:Other::draw": "changed", "type:Screen": "fields changed"}
        self.assertEqual(impact.matches(data, changed), {"method:Other::draw"})

    def test_newest_available_version_and_a_damaged_package(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mods").mkdir()
            (root / "revoked.toml").write_text('[[revoked]]\nid="good"\nsha256="' + "a" * 64 + '"')
            for name, data in [("good", package("fn enter() {}").getvalue()), ("broken", b"invalid")]:
                digest = hashlib.sha256(data).hexdigest()
                (root / f"{digest}.hmod").write_bytes(data)
                versions = [("1", "b" * 64, False), ("4", "a" * 64, False), ("2", digest, False), ("3", "c" * 64, True)]
                if name == "broken":
                    versions = [versions[2]]
                (root / "mods" / f"{name}.toml").write_text(
                    f'id="{name}"\nkind="native-mod"\n' + "".join(
                        f'[[versions]]\nversion="{v}"\npublished="2026-01-0{v}"\nfile="mod.hmod"\n'
                        f'sha256="{sha}"\nyanked={str(yanked).lower()}\n' for v, sha, yanked in versions))
            mods = list(impact.packages(root))
            self.assertTrue(mods[1]["url"].endswith("/good-2/mod.hmod"))
            text = impact.scan(mods, root, {"hook:enter": "removed"})
            self.assertIn("removed hook:enter — good", text)
            self.assertIn("unchecked packages (1) — broken", text)

    def test_repository_versions_use_recorded_https_url_and_bad_entry_is_unchecked(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mods").mkdir()
            (root / "versions").mkdir()
            digest = "a" * 64
            (root / "mods" / "repo.toml").write_text('id="repo"\nkind="native-mod"\nrepo="owner/repo"\n')
            (root / "versions" / "repo.json").write_text(json.dumps({"versions": [{
                "version": "1", "published": "2026-01-01", "file": {
                    "url": "https://downloads.example/repo.hmod", "sha256": digest}}]}))
            (root / "mods" / "bad.toml").write_text('id="bad"\nkind="native-mod"\nrepo="owner/bad"\n')
            mods = list(impact.packages(root))
            self.assertEqual(mods[1], {"id": "repo", "url": "https://downloads.example/repo.hmod", "sha256": digest})
            self.assertEqual(mods[0]["id"], "bad")
            self.assertIn("unchecked packages (1) — bad", impact.scan([mods[0]], root, {}))

    def test_one_malformed_entry_leaves_the_other_mods_checked(self):
        digest = "a" * 64
        version = f'[[versions]]\nversion="1"\npublished="2026-01-01"\nfile="mod.hmod"\nsha256="{digest}"\n'
        native = 'kind="native-mod"\n'
        good = {"id": "good", "url": f"{impact.REGISTRY}/releases/download/good-1/mod.hmod", "sha256": digest}
        unchecked = {"id": "bad", "url": "", "sha256": ""}
        for case, text in (
            ("no date", 'id="bad"\n' + native + version.replace('published="2026-01-01"\n', "")),
            ("file without url", 'id="bad"\n' + native + version.replace('"mod.hmod"', f'{{sha256="{digest}"}}')),
            ("versions of text", 'id="bad"\n' + native + 'versions=["1"]\n'),
            ("id is a number", "id=7\n" + native + version),
            ("date is a number", 'id="bad"\n' + native + version + version.replace('"2026-01-01"', "7")),
            ("digest is a number", 'id="bad"\n' + native + version.replace(f'"{digest}"', "7")),
        ):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                (root / "mods").mkdir()
                (root / "revoked.toml").write_text('[[revoked]]\nreason="no id"\n')
                (root / "mods" / "bad.toml").write_text(text)
                (root / "mods" / "good.toml").write_text('id="good"\n' + native + version)
                self.assertEqual(list(impact.packages(root)), [unchecked, good])
                self.assertIn("unchecked packages (1) — bad", impact.scan([unchecked], root, {}))

    def test_an_unquoted_date_is_ordered_with_quoted_ones(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "mods").mkdir()
            (root / "mods" / "mod.toml").write_text('id="mod"\nkind="native-mod"\n' + "".join(
                f'[[versions]]\nversion="{number}"\npublished={date}\nfile="mod.hmod"\nsha256="{number * 64}"\n'
                for number, date in (("1", '"2026-01-01"'), ("3", "2026-01-03"), ("2", '"2026-01-02"'))))
            self.assertEqual([mod["sha256"][0] for mod in impact.packages(root)], ["3"])
