"""The mod port readiness tool: parse the hook/host/Parts catalogs and match."""
import contextlib
import io
import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from tests.symlinks import symlink_or_skip
from tools.mod_port_readiness import (
    PART_KINDS,
    check,
    check_all,
    catalog_hooks,
    catalog_host,
    index_hooks,
    index_host,
    main,
    part_coverage,
    parse_hooks,
    parse_host_methods,
    scan_jar,
    scan_symbols,
    suggest_for_gap,
    _strip_prose,
)

import zipfile

ROOT = Path(__file__).resolve().parents[1]


def _hook(name, **attrs):
    """Build a one-hook declaration source from attribute pairs."""
    body = ", ".join(f'{k} = "{v}"' for k, v in attrs.items())
    return f"pub trait Hooks {{\n    #[hook({body})]\n    fn {name}();\n}}\n"


def _host(trait, method, access="WorldOnly"):
    """Build a one-method host area source."""
    return (
        f"pub trait {trait} {{\n"
        f"    /// doc\n"
        f"    #[access({access})]\n"
        f"    fn {method}();\n"
        f"}}\n"
    )


class ParseHooks(unittest.TestCase):
    def test_reads_name_side_contract_and_counterpart(self):
        source = _hook("animal_tame", side="server", contract="cancel",
                       neoforge="AnimalTameEvent")
        hooks = parse_hooks(source, file="hooks/animal_tame.rs")
        self.assertEqual(len(hooks), 1)
        hook = hooks[0]
        self.assertEqual(hook.name, "animal_tame")
        self.assertEqual(hook.side, "server")
        self.assertEqual(hook.contract, "cancel")
        self.assertEqual(hook.counterparts, ["AnimalTameEvent"])
        self.assertEqual(hook.file, "hooks/animal_tame.rs")

    def test_multiline_attribute_is_parsed(self):
        source = (
            "pub trait Hooks {\n"
            "    #[hook(\n"
            "        side = \"client\",\n"
            "        contract = \"listen\",\n"
            "        neoforge = \"AddAttributeTooltipsEvent\",\n"
            "        cancellable = false\n"
            "    )]\n"
            "    fn add_attribute_tooltips();\n"
            "}\n"
        )
        hooks = parse_hooks(source)
        self.assertEqual(len(hooks), 1)
        self.assertEqual(hooks[0].name, "add_attribute_tooltips")
        self.assertEqual(hooks[0].side, "client")
        self.assertEqual(hooks[0].counterparts, ["AddAttributeTooltipsEvent"])

    def test_none_counterpart_is_not_a_match_key(self):
        source = _hook("foo", side="server", contract="listen",
                       neoforge="none (NeoForge has no such event)")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts, [])

    def test_fabric_and_paper_counterparts_are_collected(self):
        source = _hook("bar", side="both", contract="listen",
                       neoforge="BarEvent", fabric="FabricBarEvent",
                       paper="PaperBarEvent")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts,
                         ["BarEvent", "FabricBarEvent", "PaperBarEvent"])

    def test_array_counterparts_are_expanded(self):
        source = (
            "pub trait Hooks {\n"
            "    #[hook(side = \"server\", contract = \"listen\",\n"
            "           fabric = [\"ServerTickEvents.START_SERVER_TICK\",\n"
            "                     \"ServerTickEvents.END_SERVER_TICK\"]\n"
            "    )]\n"
            "    fn tick();\n"
            "}\n"
        )
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts,
                         ["ServerTickEvents.START_SERVER_TICK",
                          "ServerTickEvents.END_SERVER_TICK"])

    def test_comma_separated_counterparts_are_split(self):
        source = _hook("chat", side="both", contract="cancel",
                       neoforge="ClientChatReceivedEvent, ClientChatReceivedEvent.Player, "
                               "ClientChatReceivedEvent.System")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts,
                         ["ClientChatReceivedEvent", "ClientChatReceivedEvent.Player",
                          "ClientChatReceivedEvent.System"])

    def test_bare_none_is_not_a_match_key(self):
        source = _hook("http", side="client", contract="listen", neoforge="none")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts, [])

    def test_trailing_paren_is_stripped_from_a_name(self):
        source = _hook("clone", side="server", contract="listen",
                       neoforge="PlayerEvent.Clone (not cancellable)")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts, ["PlayerEvent.Clone"])

    def test_commas_inside_a_paren_are_not_split(self):
        source = _hook("tilt", side="both", contract="listen",
                       paper="EntityChangeBlockEvent (for a player A, for a mob B, first)")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].counterparts, ["EntityChangeBlockEvent"])

    def test_scope_records_the_part_kind(self):
        source = _hook("b", side="server", contract="cancel",
                       scope="block", neoforge="BEvent")
        hooks = parse_hooks(source)
        self.assertEqual(hooks[0].part_kind, "block")

    def test_two_hooks_in_one_file(self):
        source = (
            _hook("a", side="server", contract="listen", neoforge="AEvent")
            + _hook("b", side="client", contract="cancel", neoforge="BEvent")
        )
        hooks = parse_hooks(source)
        self.assertEqual([h.name for h in hooks], ["a", "b"])


class ParseHostMethods(unittest.TestCase):
    def test_reads_method_trait_access_and_area(self):
        source = _host("ItemsServerHost", "max_stack_size", "Metadata")
        methods = parse_host_methods(source, file="host/items.rs")
        self.assertEqual(len(methods), 1)
        method = methods[0]
        self.assertEqual(method.name, "max_stack_size")
        self.assertEqual(method.trait, "ItemsServerHost")
        self.assertEqual(method.access, "Metadata")
        self.assertEqual(method.area, "items")

    def test_two_traits_and_their_methods(self):
        source = (
            _host("ItemsServerHost", "a")
            + _host("ItemsClientHost", "b")
        )
        methods = parse_host_methods(source)
        self.assertEqual([m.name for m in methods], ["a", "b"])
        self.assertEqual(methods[0].trait, "ItemsServerHost")
        self.assertEqual(methods[1].trait, "ItemsClientHost")

    def test_access_decorates_the_next_fn_with_other_attrs_stacked(self):
        # Attributes stack on the same item, so an access attribute still
        # decorates the `fn` that follows even when another attribute is
        # between them.
        source = (
            "pub trait T {\n"
            "    #[access(WorldOnly)]\n"
            "    #[some_other]\n"
            "    fn a();\n"
            "    #[access(WorldOnly)]\n"
            "    fn b();\n"
            "}\n"
        )
        methods = parse_host_methods(source)
        self.assertEqual([m.name for m in methods], ["a", "b"])

    def test_area_strips_compound_host_suffix(self):
        source = _host("BlockEntitiesServerHost", "x")
        method = parse_host_methods(source)[0]
        self.assertEqual(method.area, "block_entities")


class PartCoverage(unittest.TestCase):
    def test_collects_part_kinds_from_scope(self):
        hooks = parse_hooks(
            _hook("a", side="server", contract="cancel", scope="block",
                  neoforge="AEvent")
            + _hook("b", side="server", contract="cancel", scope="item",
                    neoforge="BEvent")
            + _hook("c", side="server", contract="listen", neoforge="CEvent")
        )
        coverage = part_coverage(hooks)
        self.assertIn("block", coverage)
        self.assertIn("item", coverage)
        self.assertNotIn("entity", coverage)

    def test_coverage_has_every_part_kind_as_a_key_in_the_real_catalog(self):
        coverage = part_coverage(catalog_hooks())
        # Every canonical Part kind is a key (possibly empty).
        for kind in PART_KINDS:
            self.assertIn(kind, coverage)


class Check(unittest.TestCase):
    def _indexes(self, hooks=(), methods=()):
        return index_hooks(list(hooks)), index_host(list(methods))

    def test_exact_counterpart_is_available(self):
        hook = parse_hooks(_hook("animal_tame", side="server", contract="cancel",
                                 neoforge="AnimalTameEvent"))[0]
        hi, _ = self._indexes(hooks=[hook])
        verdict = check("AnimalTameEvent", hi, {})
        self.assertEqual(verdict.status, "available")
        self.assertEqual(verdict.surface, "hook")

    def test_host_method_name_is_available(self):
        method = parse_host_methods(_host("ItemsHost", "max_stack_size"))[0]
        _, hi = self._indexes(methods=[method])
        verdict = check("max_stack_size", {}, hi)
        self.assertEqual(verdict.status, "available")
        self.assertEqual(verdict.surface, "host")

    def test_class_method_with_no_hook_is_a_gap(self):
        hi, hi2 = self._indexes()
        verdict = check("LivingEntity.doHurt", hi, hi2)
        self.assertEqual(verdict.status, "gap")

    def test_bare_event_class_with_covered_methods_is_class_partial(self):
        hook = parse_hooks(_hook("use_item", side="both", contract="cancel",
                                 neoforge="LivingEntityUseItemEvent.Start"))[0]
        hi, _ = self._indexes(hooks=[hook])
        verdict = check("LivingEntityUseItemEvent", hi, {})
        self.assertEqual(verdict.status, "class-partial")

    def test_bare_event_class_with_no_methods_is_a_gap(self):
        hi, hi2 = self._indexes()
        self.assertEqual(check("UnknownEvent", hi, hi2).status, "gap")

    def test_bare_non_event_class_is_not_a_hook(self):
        hi, hi2 = self._indexes()
        self.assertEqual(check("ItemStack", hi, hi2).status, "n/a")
        self.assertEqual(check("LivingEntity", hi, hi2).status, "n/a")

    def test_loader_annotation_is_not_a_hook(self):
        hi, hi2 = self._indexes()
        self.assertEqual(check("SubscribeEvent", hi, hi2).status, "n/a")

    def test_auto_mode_ignores_ordinary_dotted_references(self):
        hi, hi2 = self._indexes()
        # In auto-discovery a dotted reference is an ordinary member use.
        self.assertEqual(check("ItemStack.EMPTY", hi, hi2, auto=True).status, "n/a")
        self.assertEqual(check("Component.literal", hi, hi2, auto=True).status, "n/a")
        self.assertEqual(check("LivingEntity.doHurt", hi, hi2, auto=True).status, "n/a")

    def test_auto_mode_still_flags_unknown_events(self):
        hi, hi2 = self._indexes()
        self.assertEqual(check("SomeUnknownEvent", hi, hi2, auto=True).status, "gap")

    def test_a_type_nested_in_an_event_is_an_event(self):
        hi, hi2 = self._indexes()
        for symbol in ("PlayerEvent.Clone", "RenderGuiLayerEvent.Pre", "LivingEvent.LivingJumpEvent"):
            self.assertEqual(check(symbol, hi, hi2, auto=True).status, "gap", symbol)
        # Members of an event, its enums, and the loader's annotation are no hook need.
        for symbol in ("PlayerEvent.BUS", "PlayerEvent.create", "SubscribeEvent.Bus",
                       "EntityDamageEvent.DamageCause", "PlayerInteractEvent.Result", "TickEvent.Phase"):
            self.assertEqual(check(symbol, hi, hi2, auto=True).status, "n/a", symbol)

    def test_explicit_symbols_keep_the_strict_gap(self):
        hi, hi2 = self._indexes()
        # Explicit --symbols deliberately checks an unknown dotted name.
        self.assertEqual(check("ItemStack.EMPTY", hi, hi2).status, "gap")
        self.assertEqual(check("LivingEntity.doHurt", hi, hi2).status, "gap")


class ScanSymbols(unittest.TestCase):
    def test_collects_distinct_symbols_from_a_tree(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.java").write_text(
                "class A { AnimalTameEvent e; ItemStack s; }", encoding="utf-8")
            (root / "b.rs").write_text("fn f(x: LivingEntity) {}", encoding="utf-8")
            symbols, skipped = scan_symbols(root)
        self.assertIn("AnimalTameEvent", symbols)
        self.assertIn("ItemStack", symbols)
        self.assertIn("LivingEntity", symbols)
        self.assertEqual(skipped, [])

    def test_reports_unreadable_files(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.java").write_text(
                "class A { AnimalTameEvent e; }", encoding="utf-8")
            # A file with no read permission raises on read_text; the scanner
            # must report it rather than silently dropping it. Windows and
            # root read a file whatever its mode, so raise it here.
            (root / "b.java").write_text("class B { LivingEntity e; }", encoding="utf-8")
            read_text = Path.read_text

            def refuse(path, *args, **kwargs):
                if path.name == "b.java":
                    raise PermissionError(13, "Permission denied", str(path))
                return read_text(path, *args, **kwargs)

            with patch.object(Path, "read_text", refuse):
                symbols, skipped = scan_symbols(root)
        self.assertIn("AnimalTameEvent", symbols)
        self.assertTrue(skipped, "expected the unreadable entry to be reported")
        self.assertTrue(any(p.endswith("b.java") for p in skipped))


    def test_follows_a_symlinked_source_dir(self):
        # A monorepo/shared-source layout: src is a symlink. Scanning must
        # find the symbols behind it, not report a clean empty tree.
        with TemporaryDirectory() as tmp:
            real = Path(tmp) / "real"
            real.mkdir()
            (real / "E.java").write_text(
                "class E { NoSuchEvent e; }", encoding="utf-8")
            root = Path(tmp) / "mod"
            root.mkdir()
            symlink_or_skip(root / "src", real, target_is_directory=True)
            symbols, skipped = scan_symbols(root)
        self.assertIn("NoSuchEvent", symbols)
        self.assertEqual(skipped, [])

    def test_a_symlink_cycle_terminates_and_a_broken_link_is_reported(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.java").write_text(
                "class A { AnimalTameEvent e; }", encoding="utf-8")
            symlink_or_skip(root / "loop", root, target_is_directory=True)
            symlink_or_skip(root / "gone", root / "missing", target_is_directory=True)
            symbols, skipped = scan_symbols(root)
        self.assertIn("AnimalTameEvent", symbols)
        self.assertEqual(skipped, [str(root / "gone")])

    @unittest.skipUnless(hasattr(os, "mkfifo"), "needs os.mkfifo")
    def test_a_fifo_is_not_read_but_a_symlinked_file_is(self):
        # os.walk lists FIFOs (and symlinks to them) as filenames; opening
        # one would block the scan forever, so only regular files may be
        # queued. A symlink to a regular file must still be scanned.
        with TemporaryDirectory() as tmp:
            root = Path(tmp) / "mod"
            root.mkdir()
            (root / "a.java").write_text(
                "class A { AnimalTameEvent e; }", encoding="utf-8")
            shared = Path(tmp) / "Shared.java"
            shared.write_text(
                "class S { LivingDropsEvent e; }", encoding="utf-8")
            (root / "Shared.java").symlink_to(shared)
            os.mkfifo(root / "Pipe.java")
            os.mkfifo(root / "pipe")
            (root / "Link.java").symlink_to(root / "pipe")
            symbols, skipped = scan_symbols(root)
        self.assertIn("AnimalTameEvent", symbols)
        self.assertIn("LivingDropsEvent", symbols)
        self.assertEqual(skipped, [])


class StripProse(unittest.TestCase):
    def test_excludes_hook_names_from_comments_and_strings(self):
        source = (
            "// AnimalTameEvent is the old hook, now removed.\n"
            'String s = "LivingDropsEvent in a string";\n'
            "EntityTickEvent e;\n"
        )
        stripped = _strip_prose(source, ".java")
        self.assertIn("EntityTickEvent", stripped)
        self.assertNotIn("AnimalTameEvent", stripped)
        self.assertNotIn("LivingDropsEvent", stripped)

    def test_keeps_real_references_and_rstrips_only_prose(self):
        source = "fn f(x: LivingEntity) { let e = AnimalTameEvent; }\n"
        stripped = _strip_prose(source, ".rs")
        self.assertIn("LivingEntity", stripped)
        self.assertIn("AnimalTameEvent", stripped)

    def test_scan_symbols_excludes_prose(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.java").write_text(
                "// AnimalTameEvent removed\n"
                'String s = "LivingDropsEvent";\n'
                "EntityTickEvent e;\n", encoding="utf-8")
            symbols, _ = scan_symbols(root)
        self.assertIn("EntityTickEvent", symbols)
        self.assertNotIn("AnimalTameEvent", symbols)
        self.assertNotIn("LivingDropsEvent", symbols)


    def test_bare_imported_name_resolves_to_class_part(self):
        # A real Java import carries the whole package; the catalog indexes the
        # class part (`LivingEvent.LivingJumpEvent`), so the bare name must
        # resolve to that, not to the full package path.
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Mod.java").write_text(
                "import net.neoforged.neoforge.event.entity."
                "LivingEvent.LivingJumpEvent;\n"
                "class Mod { void onEvent(LivingJumpEvent e) {} }\n",
                encoding="utf-8")
            symbols, _ = scan_symbols(root)
        self.assertIn("LivingEvent.LivingJumpEvent", symbols)
        # The full package path is not a catalog key; the bare name is gone.
        self.assertNotIn("LivingJumpEvent", symbols)
        self.assertNotIn(
            "net.neoforged.neoforge.event.entity.LivingEvent.LivingJumpEvent",
            symbols)

    def test_kotlin_imports_resolve_without_a_semicolon(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Mod.kt").write_text(
                "import net.neoforged.neoforge.event.entity.living.LivingEvent.LivingJumpEvent\n"
                "import net.neoforged.neoforge.event.entity.player.PlayerEvent.Clone as Copied // renamed\n"
                "import net.neoforged.neoforge.event.tick.*\n"
                "class Mod {\n"
                "    fun jump(event: LivingJumpEvent) {}\n"
                "    fun copy(event: Copied) {}\n"
                "}\n", encoding="utf-8")
            symbols, _ = scan_symbols(root)
        self.assertEqual(symbols, {"LivingEvent.LivingJumpEvent", "PlayerEvent.Clone", "Mod"})

    def test_a_quote_in_a_text_block_hides_no_code(self):
        for suffix, block in [
            (".java", '"""\n  a 5" pipe, \\""" and PipeEvent\n  """'),
            (".kt", '"""a 5" pipe in C:\\"""'),
            (".kt", '"""PipeEvent is a "pipe""""'),
            (".toml", '"""\na 5" pipe\n"""'),
            (".toml", '1 # a pipe starts with """, not "'),
            (".toml", "'a # and a \" pipe'"),
            (".toml", "'''a 'pipe''''"),
        ]:
            with self.subTest(suffix=suffix, block=block):
                stripped = _strip_prose(f'a = {block}\nAnimalTameEvent e; b = "x";\n', suffix)
                self.assertIn("AnimalTameEvent", stripped)
                self.assertNotIn("pipe", stripped.lower())


class ScanJar(unittest.TestCase):
    def _jar(self, path, classes):
        """Write a jar of fake .class files whose constant pools hold the
        given symbol lists (each as length-prefixed UTF-8 entries, like a real
        class file's constant pool)."""
        with zipfile.ZipFile(path, "w") as jar:
            for name, syms in classes.items():
                data = b"\xca\xfe\xba\xbe"
                for symbol in syms:
                    raw = symbol.encode()
                    data += len(raw).to_bytes(2, "big") + raw
                jar.writestr(name, data)

    def test_collects_class_and_event_references(self):
        with TemporaryDirectory() as tmp:
            jar = Path(tmp) / "mod.jar"
            self._jar(jar, {
                "com/example/MyMod.class": [
                    "net/neoforged/bus/api/SubscribeEvent",
                    "net/neoforged/neoforge/event/level/AnimalTameEvent",
                    "net/minecraft/world/item/ItemStack",
                ],
            })
            symbols = scan_jar(jar)
        self.assertIn("AnimalTameEvent", symbols)
        self.assertIn("ItemStack", symbols)
        self.assertIn("SubscribeEvent", symbols)

    def test_jar_keeps_inner_class_names_together(self):
        with TemporaryDirectory() as tmp:
            jar = Path(tmp) / "mod.jar"
            self._jar(jar, {
                "com/example/Outer.class": [
                    "net/minecraft/Foo$Bar", "net/minecraft/OuterClass",
                ],
            })
            symbols = scan_jar(jar)
        self.assertIn("Foo.Bar", symbols)
        self.assertIn("OuterClass", symbols)
        # The inner class is not split into a spurious `Bar`.
        self.assertNotIn("Bar", symbols)

    def test_jar_spells_nested_events_as_the_catalog(self):
        with TemporaryDirectory() as tmp:
            jar = Path(tmp) / "mod.jar"
            self._jar(jar, {"com/example/Mod.class": [
                "net/neoforged/neoforge/event/entity/living/LivingEvent$LivingJumpEvent",
                "com/example/Mod$1", "com/example/Thing$$Lambda",
            ]})
            symbols = scan_jar(jar)
        self.assertEqual(symbols, {"LivingEvent.LivingJumpEvent", "Mod", "Thing"})
        hooks = index_hooks(catalog_hooks())
        self.assertEqual(check("LivingEvent.LivingJumpEvent", hooks, {}, auto=True).status, "available")

    def test_jar_reads_the_jars_inside_it(self):
        with TemporaryDirectory() as tmp:
            inner, outer = Path(tmp) / "inner.jar", Path(tmp) / "mod.jar"
            self._jar(inner, {"a/B.class": ["net/neoforged/neoforge/event/AnimalTameEvent"]})
            with zipfile.ZipFile(outer, "w") as jar:
                jar.write(inner, "META-INF/jarjar/inner.jar")
                jar.writestr("META-INF/jars/broken.jar", b"not a zip")
                # Its class says it is compressed in a way Python doesn't know (method 99).
                packed = bytearray(inner.read_bytes())
                for header, method in ((b"PK\3\4", 8), (b"PK\1\2", 10)):
                    packed[packed.index(header) + method] = 99
                jar.writestr("META-INF/jars/packed.jar", bytes(packed))
                jar.writestr("META-INF/jars/large.jar", inner.read_bytes() + bytes(5000))
            skipped = []
            with patch("tools.mod_port_readiness._JAR_BYTES", 5000):
                symbols = scan_jar(outer, skipped)
        self.assertEqual(symbols, {"AnimalTameEvent"})
        self.assertEqual([path.rsplit("!/", 1)[1] for path in skipped],
                         [f"META-INF/jars/{name}.jar" for name in ("broken", "packed", "large")])

    def test_jar_ignores_method_names_ending_in_event(self):
        with TemporaryDirectory() as tmp:
            jar = Path(tmp) / "mod.jar"
            self._jar(jar, {
                "com/example/Mod.class": [
                    "net/minecraft/PlayerTickEvent",   # a class
                    "handleEvent", "onEvent", "doThing",  # method names
                ],
            })
            symbols = scan_jar(jar)
        # Class names (uppercase start) are kept; lowercase method names that
        # merely end in `Event` are not treated as events.
        self.assertIn("PlayerTickEvent", symbols)
        self.assertNotIn("handleEvent", symbols)
        self.assertNotIn("onEvent", symbols)

    def test_jar_scan_feeds_the_checker(self):
        with TemporaryDirectory() as tmp:
            jar = Path(tmp) / "mod.jar"
            self._jar(jar, {
                "com/example/MyMod.class": [
                    "net/neoforged/neoforge/event/level/AnimalTameEvent",
                    "net/neoforged/neoforge/event/entity/LivingDropsEvent",
                ],
            })
            symbols = scan_jar(jar)
        hi = index_hooks(catalog_hooks())
        hhi = index_host(catalog_host())
        verdicts = check_all(symbols, hi, hhi)
        available = {v.symbol for v in verdicts if v.status == "available"}
        self.assertIn("AnimalTameEvent", available)
        self.assertIn("LivingDropsEvent", available)


class SuggestForGap(unittest.TestCase):
    def test_camel_case_tokens_match_snake_hooks(self):
        hi = index_hooks(catalog_hooks())
        # "LivingEntity.doHurt" splits to living + entity + dohurt, matching
        # living_* hooks; none are a substring hit on "hurt".
        suggestions = suggest_for_gap("LivingEntity.doHurt", hi)
        self.assertTrue(suggestions)
        self.assertTrue(any(h.name.startswith("living_") for h in suggestions))

    def test_event_class_suggests_its_hook(self):
        hi = index_hooks(catalog_hooks())
        suggestions = suggest_for_gap("EntityTickEvent", hi)
        names = [h.name for h in suggestions]
        self.assertIn("entity_tick_post", names)
        self.assertIn("entity_tick_pre", names)

    def test_player_tick_suggests_player_hooks(self):
        hi = index_hooks(catalog_hooks())
        names = [h.name for h in suggest_for_gap("PlayerTick", hi)]
        self.assertIn("player_tick_post", names)
        self.assertIn("player_tick_pre", names)

    def test_empty_symbol_returns_nothing(self):
        hi = index_hooks(catalog_hooks())
        self.assertEqual(suggest_for_gap("!!", hi), [])


class MainBehavior(unittest.TestCase):
    def _run(self, argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = main(argv)
        return code, out.getvalue(), err.getvalue()

    def test_mod_rejects_a_missing_directory(self):
        code, _out, err = self._run(["--mod", "/definitely/not/a/mod/dir"])
        self.assertEqual(code, 2)
        self.assertIn("not a directory", err)

    def test_symbols_rejects_a_missing_file(self):
        code, _out, err = self._run(["--symbols", "/definitely/not/a/file.txt"])
        self.assertEqual(code, 2)
        self.assertIn("not a file", err)

    def test_jar_rejects_a_missing_file(self):
        code, _out, err = self._run(["--jar", "/definitely/not/a/file.jar"])
        self.assertEqual(code, 2)
        self.assertIn("not a file", err)

    def test_mod_valid_dir_with_no_refs_is_clean(self):
        with TemporaryDirectory() as tmp:
            (Path(tmp) / "a.txt").write_text("no symbols here", encoding="utf-8")
            code, out, _err = self._run(["--mod", tmp])
        self.assertEqual(code, 0)
        self.assertIn("0 gap", out)

    def test_list_shows_horizon_only_hooks(self):
        code, out, _err = self._run(["--list"])
        self.assertEqual(code, 0)
        self.assertIn("Horizon-only hooks", out)


class RealCatalog(unittest.TestCase):
    """Smoke tests against the shipped declarations, not fixtures."""

    def test_hook_catalog_parses_and_indexes(self):
        hooks = catalog_hooks()
        self.assertGreater(len(hooks), 900)
        idx = index_hooks(hooks)
        self.assertIn("AnimalTameEvent", idx)
        self.assertGreater(len(idx), 300)
        for name, hooks_for_name in idx.items():
            self.assertTrue(hooks_for_name, name)
        self.assertTrue(any(not h.counterparts for h in hooks))

    def test_host_catalog_parses_and_indexes(self):
        methods = catalog_host()
        self.assertGreater(len(methods), 1000)
        idx = index_host(methods)
        self.assertIn("max_stack_size", idx)
        self.assertIn("item_key", idx)
        for name, methods_for_name in idx.items():
            self.assertTrue(methods_for_name, name)

    def test_known_symbols_and_gaps(self):
        hi = index_hooks(catalog_hooks())
        hhi = index_host(catalog_host())
        self.assertEqual(check("AnimalTameEvent", hi, hhi).status, "available")
        self.assertEqual(check("max_stack_size", hi, hhi).status, "available")
        self.assertEqual(check("DefinitelyNotARealModEvent", hi, hhi).status, "gap")

    def test_check_all_is_sorted_and_stable(self):
        hi = index_hooks(catalog_hooks())
        hhi = index_host(catalog_host())
        verdicts = check_all({"AnimalTameEvent", "ZedEvent"}, hi, hhi)
        self.assertEqual([v.symbol for v in verdicts],
                         ["AnimalTameEvent", "ZedEvent"])


if __name__ == "__main__":
    unittest.main()
