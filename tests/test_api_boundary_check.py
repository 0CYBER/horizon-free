"""Executable negative controls for the API boundary source audit."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from tools.ci import check_api_boundary as boundary


class ApiBoundaryCheckTests(unittest.TestCase):
    def findings(self, source, path="src/lib.rs"):
        return boundary.source_findings(Path(path), source)

    def assert_rule(self, source, rule="engine-type", path="src/lib.rs"):
        found = self.findings(source, path)
        self.assertIn(rule, {f.rule for f in found}, found)

    def check_crate(self, files):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "Cargo.toml").write_text(
                '[dependencies]\nhorizon-core = "1"\nserde_json = "1"\n')
            for name, text in files.items():
                path = crate / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            return boundary.check(crate)

    def test_negative_control(self):
        self.assertTrue(boundary.negative_control())

    def test_negative_control_kills_disabled_rules(self):
        real_check = boundary.check
        for rule in ("engine-type", "engine-dependency", "json-signature", "private-export"):
            with self.subTest(rule=rule):
                def mutant(crate):
                    return [f for f in real_check(crate) if f.rule != rule]
                with patch.object(boundary, "check", mutant):
                    self.assertFalse(boundary.negative_control())

    def test_negative_control_needs_each_gameplay_split_package(self):
        for crate in ("horizon_gameplay", "horizon_client_gameplay"):
            with self.subTest(crate=crate):
                with patch.object(boundary, "ENGINE", boundary.ENGINE - {crate}):
                    self.assertFalse(boundary.negative_control())

    def test_private_type_alias_is_not_a_loophole(self):
        self.assert_rule("type X = horizon_world::fluid::FluidState; pub fn f() -> X {}")

    def test_aliased_export(self):
        self.assert_rule("pub use horizon_items::items::ItemStack as Stack;")

    def test_nested_aliased_export(self):
        self.assert_rule("pub use horizon_world::{fluid::{FluidState as Fluid}};")

    def test_glob_export(self):
        self.assert_rule("pub use horizon_client_core::text::*;")

    def test_private_import_alias_in_public_signature(self):
        self.assert_rule("use horizon_world::fluid::FluidState as X; pub fn f() -> X { todo!() }")

    def test_module_alias_in_public_signature(self):
        self.assert_rule("use horizon_world as engine; pub fn f(x: engine::fluid::FluidState) {}")

    def test_private_extern_crate_alias_in_public_signature(self):
        self.assert_rule("extern crate horizon_core as core2; "
                         "pub fn f() -> core2::chunk_alias::LevelAlias { todo!() }")
        self.assert_rule("extern crate serde_json as json; "
                         "pub fn f() -> json::Value { todo!() }", "json-signature")
        self.assert_rule("mod child { extern crate horizon_world as engine; "
                         "pub fn f() -> engine::fluid::FluidState { todo!() } }")
        # Leaf vocabulary and the crate's own name stay clean through aliases.
        self.assertEqual(self.findings(
            "extern crate horizon_core as core2; "
            "pub fn f() -> core2::position::BlockPos { todo!() }"), [])
        self.assertEqual(self.findings(
            "extern crate self as mod_api; pub fn f() -> mod_api::Thing { todo!() }"), [])

    def test_private_alias_chain(self):
        self.assert_rule("use horizon_world as engine; use engine::fluid::FluidState as X; pub fn f(x: X) {}")

    def test_test_only_alias_cannot_replace_a_production_alias(self):
        # The production alias keeps its meaning in a non-test signature,
        # whichever test-only form tries to shadow it afterwards.
        for shadow in ("#[cfg(test)] extern crate self as data;",
                       "#[cfg(test)] use std as data;",
                       "#[cfg(all(test, unix))] extern crate self as data;"):
            with self.subTest(shadow=shadow):
                self.assert_rule(
                    "#[cfg(not(test))] use serde_json as data;\n" + shadow +
                    "\npub fn f() -> data::Value { todo!() }", "json-signature")
        # And a test-only alias creates no production finding either.
        self.assertEqual(self.findings(
            "#[cfg(not(test))] use std as data;\n"
            "#[cfg(test)] extern crate serde_json as data;\n"
            "pub fn f() -> data::Value { todo!() }"), [])
        self.assertEqual(self.findings(
            "#[cfg(test)] pub(crate) use serde_json as data;\n"
            "use std as data;\npub fn f() -> data::Value { todo!() }"), [])
        # cfg(test) on another item does not leak onto the next import.
        self.assert_rule(
            "#[cfg(test)] fn helper() {}\nuse serde_json as data;\n"
            "pub fn f() -> data::Value { todo!() }", "json-signature")
        # The crate-root table follows the same rule for crate:: aliases.
        found = self.check_crate({
            "src/lib.rs": "#[cfg(not(test))] use serde_json as data;\n"
                          "#[cfg(test)] extern crate self as data;\n"
                          "pub mod api;\n",
            "src/api.rs": "pub fn f() -> crate::data::Value { todo!() }\n",
        })
        self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                         [("json-signature", "api.rs")])

    def test_child_scope_cannot_mask_an_engine_import(self):
        self.assert_rule('''use horizon_core::density::DensityFunction as X;
            #[cfg(test)] mod tests { use crate::X; }
            pub fn leak() -> X {}''')
        self.assert_rule('''mod child { use horizon_world as engine;
            pub fn leak() -> engine::fluid::FluidState {} }''')

    def test_fields_and_enum_payloads(self):
        self.assert_rule("pub struct S { pub x: horizon_items::items::ItemStack }")
        self.assert_rule("pub enum E { X(horizon_items::items::ItemStack) }")

    def test_tuple_struct_and_type_alias(self):
        self.assert_rule("pub struct S(pub horizon_items::items::ItemStack);")
        self.assert_rule("pub type S = horizon_items::items::ItemStack;")

    def test_trait_method_not_explicitly_pub(self):
        self.assert_rule("pub trait T { fn f(&self) -> horizon_world::fluid::FluidState; }")

    def test_export_fragments_and_nonprivate_hidden(self):
        self.assert_rule("#[doc(hidden)] pub use horizon_world::fluid::FluidState;", path="src/exports/area.rs")
        self.assert_rule("pub mod game { pub use horizon_world::fluid::*; }", path="src/exports/area.rs")

    def test_private_scope_is_the_only_escape_hatch(self):
        self.assertEqual(self.findings("pub mod __private { pub use horizon_world::fluid::*; }"), [])
        self.assertEqual(self.findings("pub use horizon_world::fluid::*;", "src/__private.rs"), [])
        self.assert_rule("pub mod __private { pub use horizon_world::fluid::*; } pub use horizon_items::*;")

    def test_private_reexports_cannot_be_laundered_through_aliases(self):
        self.assert_rule('pub use crate::__private::FluidState as Fluid;', "private-export")
        self.assert_rule('use crate::__private as hidden; pub use hidden::FluidState as Fluid;', "private-export")
        self.assert_rule('pub use horizon_world::*;', path="src/exports/__private.rs")

    def test_json_signature_and_alias(self):
        self.assert_rule("pub fn f() -> serde_json::Value {}", "json-signature")
        self.assert_rule("use serde_json::Value as V; pub struct S { pub data: V }", "json-signature")

    def test_json_exceptions_are_narrow(self):
        self.assertEqual(self.findings("pub fn from_json(v: &serde_json::Value) {}", "src/fluid_capability.rs"), [])
        self.assert_rule("pub fn other(v: &serde_json::Value) {}", "json-signature", "src/fluid_capability.rs")
        self.assert_rule("pub fn from_json(v: &serde_json::Value) {}", "json-signature")
        self.assertEqual(self.findings("pub use serde_json;", "src/exports/serde_json.rs"), [])

    def test_recipe_source_file_exception_names_only_field_and_constructor(self):
        path = "src/crafting.rs"
        self.assertEqual(self.findings('pub struct Recipe { pub json: std::sync::Arc<serde_json::Value> }', path), [])
        self.assertEqual(self.findings('impl Recipe { pub fn new(json: serde_json::Value) -> Self {} }', path), [])
        self.assert_rule('pub struct Recipe { pub metadata: serde_json::Value }', "json-signature", path)
        self.assert_rule('impl Recipe { pub fn other() -> serde_json::Value {} }', "json-signature", path)
        self.assert_rule('pub struct Other { pub json: serde_json::Value }', "json-signature", path)

    def test_core_allowlist_is_leaf_exact(self):
        self.assertEqual(self.findings("pub use horizon_core::nbt::{Tag, Compound};"), [])
        self.assert_rule("pub use horizon_core::*;")
        self.assert_rule("pub use horizon_core::nbt::*;")
        self.assert_rule("pub use horizon_core::density::DensityFunction;")

    def test_absolute_extern_paths_in_public_types(self):
        for source in (
            "pub fn f() -> ::horizon_core::geometry::Vec3 { todo!() }",
            "pub struct S { pub x: ::horizon_core::geometry::Vec3 }",
            "pub fn f() -> Vec<::horizon_core::geometry::Vec3> { todo!() }",
            "pub fn f(x: &mut ::horizon_core::geometry::Vec3) {}",
            "pub fn f<'a>(x: &'a ::horizon_core::geometry::Vec3) {}",
            "pub fn f(x: *const ::horizon_core::geometry::Vec3) {}",
            "pub fn f(x: &dyn ::horizon_core::chunk_alias::ChunkAlias) {}",
            "pub fn f(x: impl ::horizon_core::chunk_alias::ChunkAlias) {}",
            "pub fn f<T: for<'a> ::horizon_core::chunk_alias::ChunkAlias>() {}",
            "pub fn f() -> <Local as ::horizon_core::interned_table::Interned>::Key { todo!() }",
            "pub fn f() -> <::horizon_core::geometry::Vec3 as LocalTrait>::Item { todo!() }",
        ):
            with self.subTest(source=source):
                self.assert_rule(source)
        self.assert_rule("pub fn f() -> ::serde_json::Value { todo!() }", "json-signature")

    def test_absolute_roots_after_type_introducing_syntax(self):
        for source in (
            "pub struct S(pub ::horizon_core::geometry::Vec3);",
            "pub fn f() where ::horizon_core::geometry::Vec3: Clone {}",
            "pub enum E { V(#[cfg(all())] ::horizon_core::geometry::Vec3) }",
            "pub struct S(pub(crate) ::horizon_core::geometry::Vec3);",
            "pub struct S(pub(in crate::local) ::horizon_core::geometry::Vec3);",
            "pub struct S(#[cfg_attr(all(), doc = \"field\")] ::horizon_core::geometry::Vec3);",
        ):
            with self.subTest(source=source):
                self.assert_rule(source)
        self.assert_rule("pub struct S(pub ::serde_json::Value);", "json-signature")
        for source in (
            "pub struct S(pub ::horizon_core::geometry::Direction);",
            "pub struct S(pub(crate) ::horizon_core::geometry::Direction);",
            "pub enum E { V(#[cfg(all())] ::horizon_core::geometry::Direction) }",
            "pub struct S(pub(crate) crate::horizon_core::Local);",
            "pub fn f() -> <Local as Trait>::horizon_core { todo!() }",
            "pub fn f() -> Local::<u8>::horizon_core { todo!() }",
        ):
            with self.subTest(source=source):
                self.assertEqual(self.findings(source), [])

    def test_absolute_extern_root_does_not_resolve_local_alias(self):
        self.assert_rule("mod local {} use crate::local as horizon_core; "
                         "pub fn f() -> ::horizon_core::geometry::Vec3 { todo!() }")
        self.assertEqual(self.findings("use horizon_core as std; "
                                       "pub fn f() -> ::std::string::String { todo!() }"), [])

    def test_absolute_imports_keep_extern_root_when_an_alias_shadows_it(self):
        for source in (
            "mod local {} use crate::local as horizon_core; pub use ::horizon_core::geometry::Vec3;",
            "mod local {} use crate::local as horizon_core; pub use ::horizon_core::geometry::{Vec3};",
            "mod local {} use crate::local as horizon_core; use ::horizon_core::geometry::Vec3 as X; "
            "pub fn f() -> X { todo!() }",
        ):
            with self.subTest(source=source):
                self.assert_rule(source)
        self.assertEqual(self.findings("use horizon_core as std; "
                                       "use ::std::string::String as S; pub fn f() -> S { todo!() }"), [])
        self.assertEqual(self.findings("mod local {} use crate::local as horizon_core; "
                                       "pub use ::horizon_core::geometry::Direction;"), [])
        self.assertEqual(self.findings("mod local { pub struct Vec3; } use crate::local as horizon_core; "
                                       "pub use horizon_core::Vec3;"), [])

    def test_absolute_allowed_types_and_nonroot_paths(self):
        for source in (
            "pub fn f() -> ::horizon_core::geometry::Direction { todo!() }",
            "pub fn f() -> crate::horizon_core::Local { todo!() }",
            "pub fn f() -> <Local as Trait>::horizon_core { todo!() }",
            "pub fn f() -> Local::<u8>::horizon_core { todo!() }",
            "pub fn f() { let x: Option<::horizon_core::geometry::Vec3> = None; }",
        ):
            with self.subTest(source=source):
                self.assertEqual(self.findings(source), [])
        self.assert_rule("pub use ::horizon_core::geometry::Vec3;")

    def test_strings_comments_and_implementation_are_not_signatures(self):
        source = '''
        // pub use horizon_world::fluid::*;
        /* nested /* comment */ pub use horizon_world::*; */
        pub fn f() { let _ = horizon_world::fluid::FluidState::default(); }
        const TEXT: &str = r###"pub use horizon_world::*;"###;
        '''
        self.assertEqual(self.findings(source), [])

    def test_test_only_module_is_not_surface(self):
        self.assertEqual(self.findings("#[cfg(test)] mod tests { pub use horizon_world::*; }"), [])
        self.assert_rule("#[cfg(feature = \"bad\")] pub mod x { pub use horizon_world::*; }")

    def test_generated_placeholder_types_are_checked(self):
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory)
            self.assertEqual(boundary.generated_findings(target)[0].rule, "missing-generated")
            out = target / "debug/build/horizon-mod-vocab-abcdef/out"
            out.mkdir(parents=True)
            (out / "mod_api_generated.rs").write_text('pub struct BlocksEvent { pub blocks: Vec<horizon_mod_package::content::Block> }')
            (out / "mod_api_generated_host.rs").write_text('pub trait Host { fn leak() -> serde_json::Value; }')
            found = boundary.generated_findings(target)
            self.assertEqual({f.rule for f in found}, {"engine-type", "json-signature"})
            (out / "mod_api_generated.rs").write_text('pub struct BlocksEvent { pub blocks: Vec<crate::BlockDeclaration> }')
            (out / "mod_api_generated_host.rs").write_text('pub trait Host {}')
            fixture = target / "debug/build/horizon-mod-api-gen-tests-fedcba/out"
            fixture.mkdir(parents=True)
            (fixture / "mod_api_generated.rs").write_text('pub use horizon_world::*;')
            self.assertEqual(boundary.generated_findings(target), [])
            (out / "mod_api_generated_host.rs").unlink()
            missing = boundary.generated_findings(target)
            self.assertEqual([(f.rule, f.detail) for f in missing],
                             [("missing-generated", "mod_api_generated_host.rs")])

    def test_renamed_dependencies_reach_every_file_beside_the_root_aliases(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "Cargo.toml").write_text(
                '[dependencies]\ncore2 = { package = "horizon-core", version = "1" }\n'
                'serde_json = "1"\n'
                '[package.metadata.dependencies]\nserde_json = { package = "other" }\n')
            (crate / "src/lib.rs").write_text(
                'extern crate core2 as engine;\n#[path = "../api.rs"] pub mod api;\n')
            (crate / "api.rs").write_text(
                "pub fn a() -> core2::chunk::Level { todo!() }\n"
                "pub fn b() -> crate::engine::chunk::Level { todo!() }\n"
                "pub fn c() -> ::serde_json::Value { todo!() }\n")
            self.assertEqual([(f.rule, f.line, f.detail) for f in boundary.check(crate)],
                             [("engine-type", 1, "horizon_core::chunk::Level"),
                              ("engine-type", 2, "horizon_core::chunk::Level"),
                              ("json-signature", 3, "serde_json::Value")])

    def test_a_renamed_dependency_is_its_real_crate(self):
        crates = boundary.renamed_dependencies({
            "dependencies": {
                "core-two": {"package": "horizon-core", "path": "../horizon-core"},
                "json": {"package": "serde_json", "version": "1"},
                "serde": {"version": "1"},
            },
            "target": {
                "cfg(unix)": {"dependencies": {"world": {"package": "horizon-world"}, "data": {"package": "serde_json"}}},
                "cfg(windows)": {"dependencies": {"data": {"package": "other"}}},
            },
            # Not dependencies of the crate's own source.
            "dev-dependencies": {"world": {"package": "other"}},
            "package": {"metadata": {"dependencies": {"serde_json": {"package": "other"}}}},
        })
        self.assertEqual(crates, {"core_two": ["horizon_core"], "json": ["serde_json"], "world": ["horizon_world"],
                                  "data": ["other", "serde_json"]})
        for source, rules in (
            ("pub fn f() -> core_two::chunk::Level {}", ["engine-type"]),
            ("pub fn f() -> ::core_two::chunk::Level {}", ["engine-type"]),
            ("use core_two::chunk as c; pub fn f() -> c::Level {}", ["engine-type"]),
            ("pub use world::fluid::FluidState;", ["engine-type"]),
            ("pub fn f() -> json::Value {}", ["json-signature"]),
            # Another crate on another target.
            ("pub fn f() -> data::Value {}", ["json-signature"]),
            # The allowed leaves stay allowed, and a crate's own module is not the dependency.
            ("pub fn f() -> core_two::position::BlockPos {}", []),
            ("pub fn f() -> crate::json::Value {}", []),
            # A declaration may share the dependency's name; its type still counts.
            ("pub fn json() {}", []),
            ("pub struct S { pub json: String }", []),
            ("pub struct S { pub json: json::Value }", ["json-signature"]),
            ("use json::Value as V; pub fn json() -> V {}", ["json-signature"]),
            ("use json::Value as json; pub struct S { pub json: String }", []),
            ("use json::Value as json; pub fn json() {}", []),
            ("use json::Value as json; pub struct S { pub json: json }", ["json-signature"]),
            ("pub use json;", ["json-signature"]),
            ("pub extern crate json;", ["json-signature"]),
        ):
            with self.subTest(source=source):
                found = boundary.source_findings(Path("src/lib.rs"), source, crates=crates)
                self.assertEqual([f.rule for f in found], rules)

    def test_check_scans_public_tests_files_and_path_targets(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "Cargo.toml").write_text(
                '[dependencies]\nhorizon-core = "1"\nserde_json = "1"\n')
            (crate / "src/lib.rs").write_text(
                '#[path = "../api.rs"] pub mod api;\npub mod api_tests;\n')
            (crate / "src/api_tests.rs").write_text(
                "pub fn g() -> horizon_core::chunk_alias::LevelAlias { todo!() }\n")
            # The #[path] target points back at lib.rs: dedupe, do not loop,
            # and do not double-report the files it reaches.
            (crate / "api.rs").write_text(
                '#[path = "src/lib.rs"] pub mod root;\n'
                "pub fn h() -> serde_json::Value { todo!() }\n")
            found = boundary.check(crate)
            self.assertEqual(
                sorted((f.rule, Path(f.path).name) for f in found),
                [("engine-type", "api_tests.rs"), ("json-signature", "api.rs")])

    def test_extern_crate_target_is_not_redirected_by_a_local_alias(self):
        # core2 names the extern crate horizon_core, not the local alias
        # that shadows that name; the allowed leaf stays clean.
        self.assertEqual(self.findings(
            "extern crate horizon_core as core2; use serde_json as horizon_core; "
            "pub fn f() -> core2::position::BlockPos { todo!() }"), [])
        self.assert_rule(
            "extern crate horizon_core as core2; use serde_json as horizon_core; "
            "pub fn f() -> core2::density::DensityFunction { todo!() }")

    def test_crate_qualified_root_aliases_resolve_in_nested_modules(self):
        root = "extern crate horizon_core as core2; "
        self.assert_rule(root + "pub fn f() -> crate::core2::density::DensityFunction { todo!() }")
        # A nested alias shadowing the target name must not redirect it,
        # in either direction: the leak is caught, the leaf stays clean.
        nested = root + "mod child { use serde_json as horizon_core; %s }"
        self.assert_rule(nested % "pub fn f() -> crate::core2::density::DensityFunction { todo!() }")
        self.assertEqual(self.findings(
            nested % "pub fn f() -> crate::core2::position::BlockPos { todo!() }"), [])
        self.assertEqual(self.findings(
            "extern crate self as mod_api; pub fn f() -> crate::mod_api::Thing { todo!() }"), [])
        self.assert_rule(
            "extern crate self as mod_api; pub use crate::mod_api::__private::Thing;",
            "private-export")

    def test_check_resolves_crate_aliases_from_the_root_file(self):
        found = self.check_crate({
            "src/lib.rs": "extern crate horizon_core as core2;\npub mod api;\n",
            "src/api.rs": "use serde_json as horizon_core;\n"
                          "pub fn f() -> crate::core2::density::DensityFunction { todo!() }\n"
                          "pub fn g() -> crate::core2::position::BlockPos { todo!() }\n",
        })
        self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                         [("engine-type", "api.rs")])

    def test_check_symlink_keeps_lexical_audit_context(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "Cargo.toml").write_text('[dependencies]\nhorizon-core = "1"\n')
            (crate / "src/lib.rs").write_text("pub mod api;\n")
            (crate / "src/__private.rs").write_text(
                "pub fn f() -> horizon_core::density::DensityFunction { todo!() }\n")
            try:
                (crate / "src/api.rs").symlink_to(crate / "src/__private.rs")
            except OSError:
                self.skipTest("symlinks unavailable")
            found = boundary.check(crate)
            self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                             [("engine-type", "api.rs")])

    def test_check_ignores_path_attributes_in_comments_and_strings(self):
        leak = "pub fn f() -> serde_json::Value { todo!() }\n"
        self.assertEqual(self.check_crate({
            "src/lib.rs": '// #[path = "../example.rs"] mod example;\n'
                          '/// #[path = "../example.rs"]\n'
                          'const TEXT: &str = r#"#[path = "../example.rs"]"#;\n',
            "example.rs": leak,
        }), [])
        # Raw-string path attributes are real declarations and are followed.
        for attribute in ('#[path = r"../api.rs"]', '#[path = r#"../api.rs"#]'):
            with self.subTest(attribute=attribute):
                found = self.check_crate({
                    "src/lib.rs": f"{attribute} pub mod api;\n",
                    "api.rs": leak,
                })
                self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                                 [("json-signature", "api.rs")])

    def test_check_test_only_modules_are_exempt_across_files(self):
        leak = "pub fn f() -> serde_json::Value { todo!() }\n"
        # Reached only through cfg(test) declarations: the file itself, a
        # #[path] target outside src/, and children of a test-only file.
        self.assertEqual(self.check_crate({
            "src/lib.rs": "#[cfg(test)] mod api_tests;\n"
                          '#[cfg(all(test, unix))] #[path = "../api.rs"] mod api;\n',
            "src/api_tests.rs": "mod helper;\n" + leak,
            "src/api_tests/helper.rs": leak,
            "api.rs": leak,
        }), [])
        # A non-test declaration reaching the same file retains its findings.
        found = self.check_crate({
            "src/lib.rs": "#[cfg(test)] mod api_tests;\n"
                          'pub mod also { #[path = "../api_tests.rs"] pub mod t; }\n',
            "src/api_tests.rs": leak,
        })
        self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                         [("json-signature", "api_tests.rs")])

    def test_check_follows_path_target_children_and_inline_directories(self):
        leak = "pub fn f() -> horizon_core::density::DensityFunction { todo!() }\n"
        # Ordinary child of a #[path] target resolves beside that file.
        found = self.check_crate({
            "src/lib.rs": '#[path = "../external/api.rs"] pub mod api;\n',
            "external/api.rs": "pub mod child;\n",
            "external/child.rs": leak,
        })
        self.assertEqual([(f.rule, Path(f.path).name) for f in found],
                         [("engine-type", "child.rs")])
        # Enclosing inline modules contribute to #[path] resolution; the
        # decoy at the un-nested location is not the loaded file.
        files = {
            "src/lib.rs": '#[path = "../external/mod.rs"] pub mod ext;\n',
            "external/mod.rs": 'pub mod inline { #[path = "api.rs"] pub mod api; }\n',
            "external/inline/api.rs": "pub fn clean() {}\n",
            "external/api.rs": leak,
        }
        self.assertEqual(self.check_crate(files), [])
        files["external/inline/api.rs"] = leak
        files["external/api.rs"] = "pub fn clean() {}\n"
        found = self.check_crate(files)
        self.assertEqual([f.rule for f in found], ["engine-type"])
        self.assertTrue(Path(found[0].path).as_posix().endswith("external/inline/api.rs"), found)

    def test_check_direct_path_attribute_resolves_from_the_declaring_file(self):
        leak = "pub fn f() -> serde_json::Value { todo!() }\n"
        clean = "pub fn clean() {}\n"
        # In src/api.rs a direct #[path] is relative to src/ (the declaring
        # file's directory), so ../extra.rs is <crate>/extra.rs; the clean
        # src/extra.rs decoy is not the loaded file.
        found = self.check_crate({
            "src/lib.rs": "pub mod api;\n",
            "src/api.rs": '#[path = "../extra.rs"] pub mod extra;\n',
            "extra.rs": leak,
            "src/extra.rs": clean,
        })
        self.assertEqual([f.rule for f in found], ["json-signature"])
        path = Path(found[0].path).as_posix()
        self.assertTrue(path.endswith("/extra.rs"), found)
        self.assertNotIn("/src/extra.rs", path)
        # An inline module's own #[path] is likewise relative to the
        # declaring file's directory, and modules inside it resolve under
        # that directory; the clean decoy under src/ is not loaded.
        found = self.check_crate({
            "src/lib.rs": "pub mod api;\n",
            "src/api.rs": '#[path = "../thread_files"] pub mod thread {\n'
                          '    #[path = "tls.rs"] pub mod local;\n}\n',
            "thread_files/tls.rs": leak,
            "src/thread_files/tls.rs": clean,
        })
        self.assertEqual([f.rule for f in found], ["json-signature"])
        path = Path(found[0].path).as_posix()
        self.assertTrue(path.endswith("/thread_files/tls.rs"), found)
        self.assertNotIn("/src/thread_files/tls.rs", path)
        # Ordinary children of src/api.rs still resolve under src/api/.
        found = self.check_crate({
            "src/lib.rs": "pub mod api;\n",
            "src/api.rs": "pub mod child;\n",
            "src/api/child.rs": leak,
            "src/child.rs": clean,
        })
        self.assertEqual([f.rule for f in found], ["json-signature"])
        self.assertTrue(Path(found[0].path).as_posix().endswith("src/api/child.rs"), found)

    def test_dependency_aliases_and_target_tables(self):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "Cargo.toml").write_text('''
            [dependencies]
            horizon-core = "1"
            [target.'cfg(unix)'.dependencies]
            innocent = { package = "horizon-world", version = "1" }
            [dev-dependencies]
            horizon-items = "1"
            ''')
            found = boundary.check(crate)
            self.assertEqual({f.detail for f in found}, {"horizon-world", "horizon-items"})
            self.assertTrue(all(f.rule == "engine-dependency" for f in found))


if __name__ == "__main__":
    unittest.main()
