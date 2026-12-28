import itertools
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]

from tools import port_publish as publish

DIFF = {"classes": {"changed": {"net/minecraft/world/food/FoodData": {
    "methods": {"added": [], "removed": [], "changed": ["tick(Lnet/minecraft/server/level/ServerPlayer;)V"]},
    "fields": {"added": ["exhaustionLevel F"], "removed": [], "changed": []}}}}}


def items():
    return [
        {"rank": 1, "kind": "protocol", "title": "Protocol: packets play/clientbound +1 -0 ~3",
         "files": ["crates/horizon-protocol/src/ids.rs"], "details": {"packets": {"play/clientbound": {
             "added": {"minecraft:punch": 3}, "removed": {}, "renumbered": {"minecraft:x": [1, 2]}}}}},
        {"rank": 2, "kind": "rerun", "title": "crates/w/src/food.rs: 1 vanilla classes changed", "harnesses": ["food"],
         "failed": [], "classes": {}},
        {"rank": 2, "kind": "harness-failed", "title": "Harness light: fails on 26.4", "failed": ["light"],
         "oracle": [], "harnesses": ["light"]},
        {"rank": 3, "kind": "unproved", "title": "crates/w/src/food.rs: 1 vanilla classes changed (1 methods, 1 named)",
         "files": ["crates/w/src/food.rs"], "classes": {"net/minecraft/world/food/FoodData": {
             "methods": 1, "named": ["tick"], "removed": False}}},
        {"rank": 3, "kind": "unproved", "title": "crates/c/src/sky.rs: 1 vanilla classes changed (2 methods, 0 named)",
         "classes": {"net/minecraft/client/Sky": {"methods": 2, "named": [], "removed": False}}},
        {"rank": 4, "kind": "content", "title": "New block: 2 entries", "entries": ["minecraft:a", "minecraft:b"]},
    ]


REPORT = {"old": "26.3", "new": "26.4", "summary": {"facts": {"protocol_version": [777, 780]}}, "items": items()}


class PublishTests(unittest.TestCase):
    def test_which_items_get_an_issue(self):
        self.assertEqual([publish.published(i) for i in items()], [True, False, True, True, False, False])

    def test_body_has_names_and_signatures_only(self):
        text = publish.body(items()[3], REPORT, DIFF, Path.home() / "code/horizon-parity/versions/diff-26.3-26.4")
        self.assertIn("`net.minecraft.world.food.FoodData`: 1 methods changed; Horizon's comments name tick", text)
        self.assertIn("methods changed: `tick(Lnet/minecraft/server/level/ServerPlayer;)V`", text)
        self.assertIn("fields added: `exhaustionLevel F`", text)
        self.assertIn("`~/code/horizon-parity/versions/diff-26.3-26.4`", text)
        self.assertTrue(text.startswith(publish.START) and text.rstrip().endswith(publish.END))

    def test_refuses_code(self):
        for line in ["```java\nint x = 1;\n```", "    return this.foodLevel;", "public void tick(Player player) {",
                     "- `if (x) { y(); }`", "`int remaining=42;`", "`this.field=12345;`",
                     "import net.minecraft.world.food.FoodData;"]:
            with self.assertRaises(ValueError, msg=line):
                publish.assert_no_code(line)
        publish.assert_no_code("- `<init>(Lnet/minecraft/core/RegistryAccess;Lnet/minecraft/world/Foo;)V`, `a()V`")
        publish.assert_no_code("- `ParityData.java:45: cannot find symbol: variable WORLD (class RegistryLayer)`")

    def test_a_non_compile_failure_diagnostic_reaches_the_issue(self):
        for error, expected in (("Traceback:\nKeyError: bar", "KeyError: bar"),
                                ("RuntimeError: status=1", "RuntimeError: status=1")):
            with self.subTest(error=error):
                item = {"rank": 1, "kind": "regen-failed", "title": "Generator foo: failed on 26.4",
                        "files": ["crates/foo.rs"], "error": error}
                text = publish.body(item, REPORT, DIFF, "/tmp/store")
                self.assertIn(expected, text)

    def test_a_plain_java_statement_is_refused(self):
        for line in ("    int remaining = 42;", "        doThing();", "    this.field = 12345;", "        foo(bar);"):
            with self.assertRaises(ValueError, msg=line):
                publish.assert_no_code("intro\n" + line + "\nend\n")
        publish.assert_no_code("Methods added: `foo()`\n")

    def test_a_single_marker_keeps_all_ambiguous_text(self):
        generated = publish.START + "\nnew generated\n" + publish.END
        head = ("IMPORTANT human note about workaround\n\nA second human paragraph.\n"
                "Minecraft 26.3 → 26.4: a contributor's explanation.\n")
        tail = "\n\nThe full diff is attached to my notes.\n\nMore human notes\n"
        for before, marker, after in [(head + "old generated text\n", publish.END, tail),
                                      (head, publish.START, "\nold generated text" + tail)]:
            with self.subTest(marker=marker):
                self.assertEqual(publish.merged(before + marker + after, generated),
                                 before + generated + after)

    def test_update_keeps_what_people_wrote(self):
        existing = f"Notes from a contributor.\n{publish.START}\nold\n{publish.END}\nMore notes."
        self.assertEqual(publish.merged(existing, f"{publish.START}\nnew\n{publish.END}\n"),
                         f"Notes from a contributor.\n{publish.START}\nnew\n{publish.END}\nMore notes.")
        self.assertEqual(publish.merged("no markers", "generated"), "generated")

    def test_a_marker_that_people_quote_is_not_a_boundary(self):
        start, end = publish.START, publish.END
        new, old = f"{start}\nnew\n{end}", f"{start}\nold\n{end}"
        for name, existing, expected in [
            ("end quoted above", f"keep `{end}` below\n{old}\ntail", f"keep `{end}` below\n{new}\ntail"),
            ("start quoted above", f"see `{start}`: IMPORTANT NOTES\n{old}\ntail",
             f"see `{start}`: IMPORTANT NOTES\n{new}\ntail"),
            ("both quoted above", f"between {start} and {end}\n{old}\ntail",
             f"between {start} and {end}\n{new}\ntail"),
            ("both quoted below", f"{old}\nbetween {start} and {end}", f"{new}\nbetween {start} and {end}"),
            ("a line of its own", f"{end}\nnotes\n{start}\nmore\n{old}\ntail",
             f"{end}\nnotes\n{start}\nmore\n{new}\ntail"),
            ("text on the marker's line", f"intro {start} NOTES {start}\nold\n{end} tail",
             f"intro {start} NOTES \n{new}\n tail"),
            ("edited on GitHub's page", f"notes\r\n{start}\r\nold\r\n{end}\r\ntail", f"notes\r\n{new}\r\ntail"),
        ]:
            with self.subTest(name):
                self.assertEqual(publish.merged(existing, new + "\n"), expected)
                self.assertEqual(publish.merged(expected, new), expected)  # publishing again changes nothing

    def test_markers_in_the_wrong_order_keep_all_text(self):
        start, end = publish.START, publish.END
        new = f"{start}\nnew\n{end}"
        existing = f"a\n{end}\nb\n{start}\nc"
        self.assertEqual(publish.merged(existing, new), f"a\n{end}\nb\n{new}\nc")

    def test_publishing_again_changes_nothing(self):
        start, end = publish.START, publish.END
        new = f"{start}\nnew\n{end}"
        note = f"{end} inline\nHUMAN NOTE\n{end}"
        self.assertEqual(publish.merged(note, new), f"{end} inline\nHUMAN NOTE\n{new}")
        for count in range(7):
            for parts in itertools.product((start, end, "\n", "note"), repeat=count):
                once = publish.merged("".join(parts), new)
                self.assertEqual(publish.merged(once, new), once, parts)

    def test_plan_creates_updates_and_tracks(self):
        name = "[26.4] Protocol: packets play/clientbound +1 -0 ~3"
        actions = publish.plan(REPORT, DIFF, Path("/tmp/d"), {name: (12, "old body")})
        self.assertEqual([(a, t) for a, t, _, _ in actions], [
            ("update", name), ("create", "[26.4] Harness light: fails on 26.4"),
            ("create", "[26.4] crates/w/src/food.rs: 1 vanilla classes changed (1 methods, 1 named)"),
            ("create", "[26.4] Port to Minecraft 26.4")])
        tracking = actions[-1][2]
        self.assertIn("- [ ] #12 " + name, tracking)
        self.assertIn("- rank 4: New block: 2 entries", tracking)

    def test_apply_lists_the_new_issue_numbers_in_the_tracking_issue(self):
        calls = []

        def gh(*args):
            calls.append(args)
            if args[:2] == ("label", "list"):
                return "version-port\nport-26.4\n"
            if args[:2] == ("issue", "create"):
                return f"https://github.com/o/r/issues/{100 + sum(1 for c in calls if c[:2] == ('issue', 'create'))}\n"
            return ""

        actions = publish.plan(REPORT, DIFF, Path("/tmp/d"), {})
        with mock.patch.object(publish, "gh", side_effect=gh):
            bodies = {}
            real = publish.issue

            def issue(action, name, text, number, new):
                bodies[name] = text
                return real(action, name, text, number, new)

            with mock.patch.object(publish, "issue", side_effect=issue):
                urls = publish.apply(actions, REPORT, {})
        self.assertEqual(urls["[26.4] Port to Minecraft 26.4"], "https://github.com/o/r/issues/104")
        self.assertIn("- [ ] #101 [26.4] Protocol", bodies["[26.4] Port to Minecraft 26.4"])
        self.assertFalse([c for c in calls if c[:2] == ("label", "create")])

    def test_gh_and_kira_read_utf8_whatever_the_code_page(self):
        # gh and node print UTF-8; without an encoding, Windows decodes it with the code page (cp1252 here).
        def run(command, **kwargs):
            out = json.dumps({"body": "a → b"}, ensure_ascii=False).encode("utf-8")
            return mock.Mock(stdout=out.decode(kwargs.get("encoding") or "cp1252"))

        with mock.patch.object(publish.subprocess, "run", side_effect=run):
            self.assertEqual(json.loads(publish.gh("issue", "view"))["body"], "a → b")
            self.assertEqual(publish.kira("board_list", {})["body"], "a → b")


class UsedThroughVersionPortTests(unittest.TestCase):
    """The module is used through `tools/version_port.py`; run on its own it says so."""

    def test_it_says_how_it_is_used(self):
        result = subprocess.run([sys.executable, str(ROOT / "tools/port_publish.py"), "--help"],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("version_port.py", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
