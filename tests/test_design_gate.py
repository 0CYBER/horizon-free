"""Design decisions from GitHub event data. No live GitHub or reviewer calls."""
import base64
import json
import re
import unittest
from datetime import datetime, timedelta, timezone
from unittest import mock

from tests.test_ci_concurrency import ROOT, yaml
from tools.ci import design_gate as gate, design_note, surface_report

REVIEWERS = {8, 9, 10}
ISSUE = {"number": 17, "user": {"id": 8}, "title": "Design: sample terrain", "state": "open",
         "body": "\r\n\r\n".join(f"### {q}\r\n\r\nAn answer" for q in gate.QUESTIONS)}
PR = {"number": 18, "user": {"id": 9}, "title": "feature: expose a sample", "body": "Design: #17\r\n",
      "base": {"ref": "main"}, "draft": False, "head": {"sha": "a" * 40}, "changed_files": 1, "state": "open"}


def comment(body, author=10, kind="User"):
    return {"body": body, "user": {"id": author, "type": kind}, "created_at": "t0", "updated_at": "t0"}


def approve(decision, author=10):
    return comment("/design approve " + decision.token, author)


def file(path, patch, status="modified"):
    return {"filename": path, "patch": patch, "status": status}


class DetectionTests(unittest.TestCase):
    def test_issue_form_can_be_approved_and_placeholders_do_not_count(self):
        form = yaml.safe_load((ROOT / ".github/ISSUE_TEMPLATE/design.yml").read_text())
        body = "\n".join(f"### {field['attributes']['label']}\nSample" for field in form["body"]
                         if field["type"] == "textarea")
        self.assertTrue(gate.proposal({"body": body}))
        self.assertFalse(gate.missing(body))
        self.assertEqual(gate.missing(body.replace("Sample", "<!-- pending -->", 1)), ["Limitation"])
        self.assertEqual(gate.missing(body.replace("Sample", "_No response_", 1)), ["Limitation"])

    def test_surface_additions_even_in_fix_prs_and_new_wire_calls(self):
        old = {"items": [{"id": "type:Old"}]}
        after = surface_report.api_keys([old, {"id": "hook:new"}], {"calls": [{"key": "Host::view"}]})
        self.assertEqual(after - surface_report.api_keys(old, {}), {("item", "hook:new"), ("call", "Host::view")})
        self.assertTrue(gate.reasons({"title": "fix: narrow change"}, [], growth=True))

    def test_non_vanilla_features_and_new_platform_declarations(self):
        for path, patch in [
            ("crates/horizon-mod-vocab/src/host/levels.rs", "+    fn bulk_sample("),
            ("crates/horizon-mod-vocab/src/hooks/x.rs", "+    #[hook("),
            ("crates/horizon-mod-vocab/src/world.rs", "+pub struct Motion {"),
            ("crates/horizon-mod-vocab/src/wire/wire_handlers.rs", '+handler!(dyn Motor, "Motor");'),
            ("crates/horizon-mod-api-gen/src/capability_providers.rs", '+  ("Block", "Motor", 3),'),
            ("tools/layers.json", '+   "horizon-example": "platform",'),
            ("crates/horizon-client/src/game/modding/view.rs", "+pub(super) fn draw() {"),
        ]:
            with self.subTest(path=path):
                self.assertTrue(gate.reasons({"title": "fix: misc"}, [file(path, patch, "added")]))
        self.assertTrue(gate.reasons(PR, [file("crates/horizon-client/src/game.rs", "+do_something();")]))

    def test_custom_key_without_a_wire_change_gets_the_narrow_review(self):
        new = file("crates/horizon-mod-vocab/src/kinetic.rs", "+pub const KINETIC: CapabilityKey<dyn Motor> =")
        self.assertIn("capability or wire contract", gate.reasons({"title": "fix: power"}, [new]))

    def test_bundled_mod_needs_design_even_without_a_feature_label_or_sdk_growth(self):
        manifest = "extras/mods/map/horizon-mod.toml"
        official = "crates/horizon-official/src/lib.rs"
        host = "crates/horizon-mod-host/src/loading.rs"
        pr = dict(PR, title="refactor: move the provider", body="## Kind\n- [x] bug", labels=[{"name": "bug"}])
        for change in [
            file(manifest, None, "added"),
            dict(file(manifest, None, "renamed"), previous_filename="docs/examples/map/horizon-mod.toml", changes=0),
            file(manifest, '-id = "old"\n+id = "new"'),
            file(manifest, "+builtin = true"),
            file(manifest, '-id = "old"\n+"id" = "new"'),
            file(manifest, "-builtin = false\n+'builtin' = true"),
            file(official, "+    horizon_game::register_builtin_mod(map::BUILTIN);"),
            file(official, "     horizon_game::register_builtin_mod(\n-    old::BUILTIN,\n+    map::BUILTIN,\n     );"),
            file(official, "+    horizon_game::BuiltinMod {"),
            file(official, "+        manifest_toml: horizon_map::MANIFEST_TOML,"),
            file(official, "+    &horizon_map::game::HOOKS,"),
            file(official, "+    hooks::register(&map::HOOKS)?;"),
            file(official, "+    horizon_mod_host::register_builtin(map::BUILTIN);"),
            dict(file(official, "+    // more providers"), additions=5),
            dict(file(official, None, "renamed"), previous_filename="tests/map.rs", changes=0, additions=0),
            file(host, "+const RULES: &[BuiltinMod] = &[BuiltinMod {"),
            file(host, "+    manifest_toml: horizon_farms::MANIFEST_TOML,"),
            file(host, None),
        ]:
            with self.subTest(change=change):
                signals = gate.reasons(pr, [change])
                self.assertIn("new bundled provider", signals)
                self.assertEqual(gate.pull_decision(pr, signals, [], REVIEWERS, None).label, "needs-design")

    def test_only_moves_within_the_same_host_cancel_a_registration(self):
        registration = "    manifest_toml: horizon_map::MANIFEST_TOML,"
        added = file("crates/horizon-official/src/client.rs", "+" + registration, "added")
        for old, needs_design in [
            ("crates/horizon-official/src/lib.rs", False),
            ("crates/horizon-official/src/tests.rs", True),
            ("crates/horizon-mod-host/src/loading.rs", True),
        ]:
            removed = file(old, "-" + registration, "removed")
            self.assertEqual(bool(gate.reasons({}, [added, removed])), needs_design, old)

    def test_bundled_mod_maintenance_and_examples_do_not_require_a_new_design(self):
        manifest = "extras/mods/inventory/horizon-mod.toml"
        official = "crates/horizon-official/src/lib.rs"
        for change in [
            file(manifest, '-version = "1"\n+version = "2"'),
            file(manifest, '-id = "inventory"\n+id="inventory" # unchanged'),
            file(manifest, "-id = 'inventory'\n+\"id\" = \"inventory\""),
            file(manifest, None, "removed"),
            dict(file(manifest, None, "renamed"), previous_filename="extras/mods/old/horizon-mod.toml", changes=0),
            file("extras/mods/inventory/src/lib.rs", "+fn fix_sorting() {}"),
            file("extras/mods/inventory/tests/data/horizon-mod.toml", "+builtin = true", "added"),
            file("docs/examples/map/horizon-mod.toml", "+builtin = true", "added"),
            file("crates/horizon-official/src/tests.rs", "+    register_builtin_mod(sample);", "added"),
            file(official, "+    // Called after register_builtin_mod(builtin)."),
            file(official, "+#[cfg(test)]\n+mod tests {\n+    fn check() {\n"
                           "+        horizon_game::register_builtin_mod(map::BUILTIN);\n+    }\n+}"),
            file(official, "+use horizon_game::BuiltinMod;\n"
                           "-    horizon_game::register_builtin_mod(horizon_game::BuiltinMod {\n"
                           "+    horizon_game::register_builtin_mod(BuiltinMod {\n"
                           "         built: horizon_inventory::BUILT,"),
            file(official, "-    &horizon_inventory::HOOKS,\n+        &horizon_inventory::HOOKS, // before HUD"),
            file(official, "-    horizon_game::register_builtin_mod(map::BUILTIN);"),
            dict(file(official, None), additions=0, deletions=7000),
        ]:
            self.assertFalse(gate.reasons({"title": "fix: maintain inventory"}, [change]), change)

    def test_inline_tests_do_not_hide_a_new_production_registration(self):
        test = "+#[cfg(test)]\n+mod tests {\n+    fn runs() {}\n+}\n"
        registration = "+    horizon_game::register_builtin_mod(map::BUILTIN);"
        for separator in ["", "@@ -52,2 +56,3 @@ fn register() {\n"]:
            change = file("crates/horizon-official/src/lib.rs", test + separator + registration)
            self.assertIn("new bundled provider", gate.reasons({}, [change]))
        change = file("crates/horizon-official/src/lib.rs", "-#[cfg(test)]\n mod sample {\n"
                      "     fn init() { register_builtin_mod(map::BUILTIN); }\n }")
        self.assertIn("new bundled provider", gate.reasons({}, [change]))

    def test_partial_hunk_in_test_module_uses_the_matching_blob(self):
        registration = "        register_builtin_mod(map::BUILTIN);"
        head = ["#[cfg(test)]", "mod tests {", "    fn check() {", registration, "    }", "}", ""]
        change = dict(file("crates/horizon-official/src/lib.rs", "@@ -3,2 +3,3 @@\n     fn check() {\n+"
                           + registration + "\n     }"), sha="1" * 40, additions=1)
        api = gate.Github("example/repo")
        pr = dict(PR, title="bug: change a test", body="")
        api.comments = lambda n: []
        api.pages = lambda path: [change]
        api.get = lambda path: pr if path == "pulls/18" else {
            "encoding": "base64", "content": base64.b64encode("\n".join(head).encode()).decode()}
        self.assertFalse(api.evaluate(18)[0].blocked)
        head[0] = "// Production"
        self.assertTrue(api.evaluate(18)[0].blocked)
        head[0] = "#[cfg(test)]"
        head[3] = "        unrelated();"
        self.assertTrue(api.evaluate(18)[0].blocked)

    def test_ordinary_fixes_parity_tests_docs_and_moves_pass(self):
        for files in [
            [file("crates/horizon-mod-vocab/src/host/levels.rs", "+    return Some(1);")],
            [file("crates/horizon-client/src/game.rs", "+    fn vanilla() {}")],
            [file("crates/horizon-client/src/game/modding/old.rs", "-fn run() {}"),
             file("crates/horizon-client/src/game/modding/new.rs", "+fn run() {}", "added")],
            [file("crates/horizon-mod-vocab/src/tests.rs", "+pub struct Fixture;")],
            [file("crates/horizon-client-render/src/gfx/draw_frame/native_prepass.rs", "+pub struct Frame;", "added")],
        ]:
            self.assertFalse(gate.reasons({"title": "parity: fix vanilla"}, files), files)
        self.assertFalse(gate.reasons(PR, [file("docs/feature.md", "+description")]))

    def test_a_file_moved_unchanged_inside_its_crate_adds_nothing(self):
        def move(old, new, **fields):
            # GitHub's file list has no `patch` for it.
            return {"filename": new, "previous_filename": old, "status": "renamed", "changes": 0, **fields}

        vocab, game = "crates/horizon-mod-vocab/src/", "crates/horizon-client/src/game/"
        for files in [
            [move(vocab + "host/levels.rs", vocab + "host/world/levels.rs")],
            [move(vocab + "wire/handlers.rs", vocab + "wire/server/handlers.rs")],
            [move(game + "chat.rs", game + "interface/chat.rs")],
        ]:
            self.assertFalse(gate.reasons(PR, files), files)
        # A file that comes from outside the SDK or from a test, or whose patch is too long to list.
        for file_ in [
            move(game + "motion.rs", vocab + "motion.rs"),
            move(vocab + "tests/motion.rs", vocab + "motion.rs"),
            move(vocab + "host/levels.rs", vocab + "host/world/levels.rs", changes=9000),
        ]:
            self.assertIn("mod API declaration", gate.reasons({"title": "fix: misc"}, [file_]), file_)

    def test_feature_label_and_kind_checkbox_override_stale_title(self):
        files = [file("crates/horizon-client/src/game.rs", "+    run();")]
        parity = dict(PR, body="## Kind\n- [x] parity\n")
        self.assertFalse(gate.reasons(parity, files))
        manual = dict(PR, title="new option", body="", labels=[{"name": "extra"}])
        self.assertIn("new game feature", gate.reasons(manual, files))

    def test_launcher_feature_with_shared_icons_and_game_formatting_is_not_gameplay(self):
        pr = {"title": "feature(launcher): accessible switches"}
        files = [file("launcher/src/main.rs", "+draw();"),
                 file("crates/horizon-theme/src/lib.rs", '+    "settings-02",'),
                 file("crates/horizon-mod-package/src/lib.rs", "+#[cfg(unix)]"),
                 file("crates/horizon-client/src/game/interface/chat.rs", "-self.ui\n-    .chat.draw();\n+self.ui.chat.draw();")]
        self.assertFalse(gate.reasons(pr, files))
        files.append(file("crates/horizon-client/src/game.rs", "+simulate_farms();"))
        self.assertIn("new game feature", gate.reasons(pr, files))

    def test_generator_helper_is_not_an_sdk_declaration(self):
        files = [file("crates/horizon-mod-api-gen/src/functions.rs", "+pub use mod_surface::target::key;")]
        self.assertFalse(gate.reasons({"title": "bug(mods): resolve a mixin target"}, files))
        self.assertTrue(gate.reasons({}, files, growth=True))


class InternalReviewTests(unittest.TestCase):
    task = dict(ISSUE, title="Move reconnect", body="Keep the existing retry settings.")
    ordinary = dict(PR, title="refactor(multiplayer): move reconnect", body="## Kind\n- [x] refactor")
    pr = dict(ordinary, body="Architecture: #17\nFixes #17\n" + ordinary["body"])
    moves = [file("crates/horizon-client/src/reconnect.rs", "-fn retry() {}"),
             file("crates/horizon-reconnect/src/lib.rs", "+fn retry() {}", "added")]
    hook = file("crates/horizon-hooks/src/disconnect.rs", "+pub trait Provider: crate::Hooks {", "added")

    def review(self, comments=(), *, pr=None, files=None, growth=False, issue=None, discussion=()):
        pr = pr or self.pr
        signals = gate.reasons(pr, files if files is not None else [self.hook], growth)
        return gate.pull_decision(pr, signals, comments, REVIEWERS, lambda n: (issue or self.task, discussion))

    def test_code_motion_is_ordinary_but_an_internal_boundary_needs_one_pr_review(self):
        self.assertFalse(self.review(pr=self.ordinary, files=self.moves).blocked)
        self.assertEqual(self.review(files=self.moves).label, "needs-architecture")
        for body in ("", "<!-- Architecture: #17 -->", "Architecture: #17\nArchitecture: #18"):
            missing = self.review(pr=dict(self.ordinary, body=body))
            self.assertEqual(missing.label, "needs-architecture")
            self.assertFalse(missing.token)
        for change in (
            self.hook,
            file("crates/horizon-hooks/src/lib.rs", "+    fn name_decoration(\n+        &self,\n"
                 "+        player: &Player,\n+    ) -> Option<Decoration> {"),
            file("crates/horizon-hooks/src/lib.rs", None),
            dict(file("crates/horizon-platform/src/lib.rs", "+// ..."), additions=5),
            file("crates/horizon-hooks/src/settings.rs", "+    fn bindings(&self, visit: &mut Visitor) {}"),
            file("crates/horizon-platform/src/lib.rs", "+    pub use horizon_pvp_hud::counters;"),
            file("crates/horizon-platform/src/lib.rs", " pub use horizon_hooks::{\n+    Reconnect,\n };"),
            file("crates/horizon-official/src/lib.rs", "+    hooks::disconnect::register(&retry::HOOKS);"),
            file("crates/horizon-official/src/lib.rs", "+    hooks::disconnect::register(\n"
                 "+        &retry::HOOKS,\n+    );"),
            file("crates/horizon-pvp-hud/src/lib.rs", "+static COUNTERS: Slot<dyn Counters> = Slot::new();"),
        ):
            with self.subTest(change=change):
                files = self.moves + [change]
                self.assertEqual(self.review(pr=self.ordinary, files=files).label, "needs-architecture")
                decision = self.review(files=files)
                self.assertEqual(decision.label, "needs-architecture")
                self.assertTrue(decision.blocked)
                self.assertEqual(self.review([approve(decision)], files=files).label, "architecture-approved")

    def test_internal_moves_cancel_only_in_the_same_production_crate(self):
        interface = "pub trait Provider: crate::Hooks {"
        for path, blocked in [("crates/horizon-hooks/src/lib.rs", False),
                              ("crates/horizon-hooks/src/tests.rs", True),
                              ("crates/horizon-client/src/lib.rs", True)]:
            files = [file(path, "-" + interface, "removed"), self.hook]
            self.assertEqual(self.review(pr=self.ordinary, files=files).blocked, blocked)
        tests = "+#[cfg(test)]\n+mod tests {\n+    pub fn example() {}\n+}"
        files = [file("crates/horizon-hooks/src/lib.rs", tests + "\n+// Slot<dyn Provider>")]
        self.assertFalse(self.review(pr=self.ordinary, files=files).blocked)

    def test_private_helpers_and_regrouping_existing_exports_are_ordinary(self):
        helpers = file("crates/horizon-hooks/src/registry.rs",
                       " impl<T> Registry<T> {\n+    fn take(&self) -> Vec<T> {\n+        vec![]\n+    }\n }")
        exports = file("crates/horizon-platform/src/lib.rs", "-pub use horizon_hooks::{Client, Server};\n"
                       "+pub use horizon_hooks::Client;\n+pub use horizon_hooks::Server;")
        wrap = file("crates/horizon-official/src/lib.rs", "-hooks::disconnect::register(&retry::HOOKS);\n"
                    "+hooks::disconnect::register(\n+    &retry::HOOKS,\n+);")
        self.assertFalse(self.review(pr=self.ordinary, files=[helpers, exports, wrap]).blocked)

    def test_extracting_existing_settings_to_a_new_module_does_not_add_a_setting(self):
        source = file("crates/horizon-client-render/src/pvp.rs", "-pub struct Hud {\n-    pub cps: bool,\n-}")
        for path in ["crates/horizon-client-render/src/pvp/settings.rs", "crates/horizon-pvp-hud/src/settings.rs"]:
            target = file(path, "+pub struct Hud {\n+    pub cps: bool,\n+}", "added")
            self.assertFalse(self.review(pr=self.ordinary, files=[source, target]).blocked)
            self.assertEqual(self.review(files=[source, target, self.hook]).label, "needs-architecture")
            self.assertEqual(self.review(pr=self.ordinary, files=[target]).label, "needs-design")
            unrelated = dict(source, patch=source["patch"].replace("Hud", "Debug"))
            self.assertEqual(self.review(pr=self.ordinary, files=[unrelated, target]).label, "needs-design")

    def test_an_observable_change_needs_a_scope_check_when_presented_as_a_refactor(self):
        for change in (
            file("launcher/lang/en.json", '+  "Cannot fetch releases": "Cannot fetch releases",'),
            file("crates/horizon-client/src/menu.rs", '+    Text::tr("example.enabled")'),
            file("crates/horizon-client/src/save.rs", '+    tag.insert("Custom", value);'),
            file("crates/horizon-protocol/src/packets/play.rs", "+    w.write_var_int(id);"),
            file("crates/horizon-protocol/src/packets/configuration.rs", "-w.bool(v.allows_listing);\n+w.bool(true);"),
            file("crates/horizon-world/src/chunk.rs", '-map.insert(key("sections"), Tag::List(Vec::new()));'),
            file("launcher/src/error.rs", ' trf(\n-    "Old {message}",\n+    "New {message}",\n     &args,\n );'),
        ):
            with self.subTest(path=change["filename"]):
                self.assertEqual(self.review(pr=self.ordinary, files=[change]).label, "needs-architecture")
                for kind in ("bug", "parity", "perf"):
                    pr = dict(self.ordinary, title=f"{kind}: existing behavior", body="")
                    self.assertFalse(self.review(pr=pr, files=[change]).blocked)
        moved = [file("crates/horizon-client/src/old.rs", '-Text::tr("existing")', "removed"),
                 file("crates/horizon-client/src/new.rs", '+    Text::tr("existing")', "added")]
        self.assertFalse(self.review(pr=self.ordinary, files=moved).blocked)

    def test_partial_diffs_use_the_current_file_to_distinguish_tests_and_interfaces(self):
        registration = "        hooks::register(&example::HOOKS);"
        change = dict(file("crates/horizon-official/src/lib.rs", "@@ -4,0 +4 @@\n+" + registration), sha="1" * 40)
        head = "#[cfg(test)]\nmod tests {\n    fn register() {\n" + registration + "\n    }\n}"
        self.assertFalse(gate.reasons(self.ordinary, [change], read_blob=lambda sha: head))
        export = dict(file("crates/horizon-platform/src/lib.rs", "@@ -3,0 +3 @@\n+    Server,"), sha="2" * 40)
        head = "pub use horizon_hooks::{\n    Client,\n    Server,\n};"
        self.assertEqual(gate.reasons(self.ordinary, [export], read_blob=lambda sha: head), [gate.INTERNAL])

    def test_task_and_pr_revision_must_match_an_independent_human_decision(self):
        pr = dict(self.pr, body="Architecture: #17\nFixes #17")
        pending = self.review(pr=pr)
        approval = approve(pending)
        self.assertFalse(self.review([approval], pr=pr).blocked)
        for invalid in [approve(pending, 9), approve(pending, 8), approve(pending, 99),
                        dict(approval, updated_at="edited"), comment(approval["body"], kind="Bot")]:
            self.assertTrue(self.review([invalid], pr=pr).blocked)
        for changed in [dict(pr, number=22), dict(pr, head={"sha": "b" * 40}),
                        dict(pr, body="Architecture: #23"), self.ordinary]:
            self.assertTrue(self.review([approval], pr=changed).blocked)
        for task in [dict(self.task, body="Changed"), dict(self.task, state="closed"), dict(self.task, pull_request={})]:
            self.assertTrue(self.review([approval], pr=pr, issue=task).blocked)
        for decision in [comment("/design hold"), comment("/design mod"), dict(approval, updated_at="edited")]:
            self.assertTrue(self.review([approval, decision], pr=pr).blocked)
            self.assertTrue(self.review([approval], pr=pr, discussion=[decision]).blocked)

    def test_architecture_cannot_approve_full_design_work(self):
        pr = dict(self.pr, body="Architecture: #17", labels=[{"name": "architecture-approved"}])
        approved = [approve(self.review(pr=pr))]
        for change in [
            file("tools/layers.json", '+   "horizon-example": "platform",'),
            file("crates/horizon-client-render/src/extras.rs", "+    pub new_toggle: bool,"),
            file("crates/horizon-telemetry/src/lib.rs", "+    pub new_measurement: u64,"),
            file("crates/horizon-mod-vocab/src/lib.rs", "+pub trait New {}"),
            file("crates/horizon-mod-api-gen/src/wire.rs", "+handler!(New);"),
            file("crates/horizon-client/src/game.rs", "+#[mod_api::host_call]"),
            file("crates/horizon-client/src/game/extras/feature.rs", "+fn new_gameplay() {}", "added"),
            file("extras/mods/map/horizon-mod.toml", None, "added"),
            file("crates/horizon-official/src/lib.rs", "+hooks::register(&map::HOOKS);"),
        ]:
            with self.subTest(change=change):
                self.assertEqual(self.review(approved, pr=pr, files=[self.hook, change]).label, "needs-design")
        self.assertEqual(self.review(approved, pr=pr, growth=True).label, "needs-design")
        for kind in ("feature", "extra"):
            kind_body = pr["body"] + f"\n## Kind\n- [x] {kind}"
            for changed in [dict(pr, labels=[{"name": kind}]), dict(pr, body=kind_body),
                            dict(pr, body=kind_body + "\n- [x] refactor")]:
                self.assertEqual(self.review(approved, pr=changed).label, "needs-design")
        for link in ("Design: #17", "Design: #17\nArchitecture: #17"):
            self.assertEqual(self.review(approved, pr=dict(pr, body=link)).label, "needs-design")

    def test_unrelated_votes_neither_lift_a_hold_nor_require_design_after_the_hook_is_removed(self):
        approved = [approve(self.review())]
        ordinary = dict(self.ordinary, head={"sha": "c" * 40})
        self.assertFalse(self.review(approved, pr=ordinary, files=self.moves).blocked)
        for action, label in [("mod", "belongs-in-mod"), ("hold", "needs-design")]:
            history = [comment(f"/design {action}"), comment("/design approve 0000000000000000")]
            self.assertEqual(self.review(approved, discussion=history).label, label)
            self.assertEqual(self.review(approved + history).label, label)
            self.assertEqual(self.review(history, pr=ordinary, files=self.moves).label, label)
        resolved = [comment("/design hold"), approve(gate.issue_decision(ISSUE, [], REVIEWERS))]
        self.assertEqual(self.review(issue=ISSUE, discussion=resolved).label, "needs-architecture")

    def test_bot_verify_and_queue_recheck_the_same_approval(self):
        api = gate.Github("example/repo")
        pr = dict(self.pr, labels=[{"name": "needs-design"}])
        api.get = lambda path: pr
        api.pages = lambda path: [self.hook]
        api.issue = lambda n: (self.task, [])
        comments = [{"id": 7, "body": gate.MARK, "user": {"id": gate.ACTIONS_ID}}]
        api.comments = lambda n: comments
        api.reviewers = REVIEWERS
        with mock.patch.object(gate.pr_labels, "Api") as labels, mock.patch.object(gate.ns, "gh") as gh:
            labels.return_value.existing_labels.return_value = set(gate.LABELS)
            design_note.publish(api, {"pull_request": pr}, "budgeted")
            labels.return_value.remove.assert_called_once_with(18, "needs-design")
            labels.return_value.add.assert_called_once_with(18, ["needs-architecture"])
            note = gh.call_args.args[-1]
            self.assertNotIn("After issue approval", note)
            self.assertIn("/design approve", note)
            self.assertIn(pr["head"]["sha"], note)
        with self.assertRaisesRegex(gate.ns.Refused, "needs-architecture"):
            api.check(18, pr["head"]["sha"])
        comments.append(approve(api.evaluate(18)[0]))
        api.check(18, pr["head"]["sha"])
        self.assertFalse(design_note.request_review(pr, [gate.INTERNAL], api.evaluate(18)[0], "budgeted"))
        with self.assertRaisesRegex(gate.ns.Refused, "new public SDK"):
            api.check(18, pr["head"]["sha"], growth=True)
        api.get = mock.Mock(side_effect=[pr, dict(pr, labels=[{"name": "feature"}])])
        with self.assertRaisesRegex(gate.ns.Refused, "changed during"):
            api.check(18, pr["head"]["sha"])


class ApprovedOnce(unittest.TestCase):
    """An approved plan covers its PR, except for changes to what published mods rely on."""
    game = dict(file("crates/horizon-client/src/game/terrain.rs", "@@ -4,0 +5 @@\n+fn generate() {}"), sha="ordinary")
    MARKED = "\n".join(["use x;", "", "#[horizon_mod_api_macros::replaceable]", "pub fn fog(", "    a: u8,", "    b: u8,",
                        "    c: u8,", "    d: [u8; 3],", ") -> u8 {", "    a", "}", "fn other() {}", "// end"])
    api_change = file("crates/horizon-mod-vocab/src/world.rs", "+pub struct Motion {")

    def setUp(self):
        self.issue, self.files, self.comments, self.pr = ISSUE, [self.game], [], dict(PR, labels=[{"name": "extra"}])
        self.discussion = [approve(gate.issue_decision(ISSUE, [], REVIEWERS))]
        self.api = gate.Github("example/repo")
        self.api.reviewers = REVIEWERS
        self.api.get = lambda path: self.pr
        self.api.pages = lambda path: self.files
        self.api.comments = lambda n: self.comments
        self.api.issue = lambda n: (self.issue, self.discussion)
        self.api.read_blob = {"ordinary": "// a\n" * 9, "marked": self.MARKED}.get

    def decide(self, growth=False):
        """The bot, the PR's check and the merge queue all go through `evaluate`."""
        self.pr = dict(self.pr, changed_files=len(self.files))
        decision = self.api.evaluate(18, growth=growth)[0]
        head = self.pr["head"]["sha"]
        if decision.blocked:
            with self.assertRaises(gate.ns.Refused):
                self.api.check(18, head, growth)
        else:
            self.api.check(18, head, growth)
        return decision

    def push(self, sha="b"):
        self.pr = dict(self.pr, head={"sha": sha * 40})

    def test_an_approved_plan_covers_the_pr_and_its_later_pushes(self):
        self.assertEqual(self.decide().label, "design-approved")
        self.push()
        self.assertEqual(self.decide().label, "design-approved")
        for change in [
            file("extras/mods/map/horizon-mod.toml", "+builtin = true", "added"),
            dict(file("crates/horizon-official/src/lib.rs", "+    horizon_mod_host::register_builtin(map::BUILTIN);"),
                 sha="ordinary"),
            file("tools/layers.json", '+   "horizon-example": "platform",'),
            dict(file("docs/picture.png", None, "added"), additions=0, deletions=0),
            dict(file("crates/horizon-world/src/new.rs", None, "renamed"), sha="ordinary", changes=0,
                 previous_filename="crates/horizon-world/src/old.rs"),
            file("crates/horizon-core/src/density/shape.rs", "+fn sample() {}", "added"),
            # The body and the neighbours of a replaceable function.
            dict(file("crates/horizon-world/src/fog.rs", "@@ -10 +10 @@\n-    b\n+    a"), sha="marked"),
            dict(file("crates/horizon-world/src/fog.rs", "@@ -12,2 +12 @@\n fn other() {}\n-// old"), sha="marked"),
        ]:
            with self.subTest(change=change):
                self.files = [change]
                self.assertEqual(self.decide().label, "design-approved")

    def test_an_edited_closed_or_self_approved_plan_blocks(self):
        for issue in [dict(ISSUE, body=ISSUE["body"] + " and a solver"), dict(ISSUE, title="Design: more"),
                      dict(ISSUE, state="closed"), dict(ISSUE, number=19)]:
            self.issue = issue
            self.assertTrue(self.decide().blocked)
        self.issue = ISSUE
        for user in (8, 9, 11):  # The plan's author, the PR's author and somebody who isn't a reviewer.
            self.discussion = [approve(gate.issue_decision(ISSUE, [], REVIEWERS), user)]
            self.assertTrue(self.decide().blocked)

    def test_a_contract_change_still_needs_an_approval_per_revision(self):
        surface = "crates/horizon-client/src/world.rs"
        for change in [
            self.api_change,
            file("crates/horizon-mod-vocab/src/world.rs", "-pub struct Motion {", "removed"),
            file("crates/horizon-mod-vocab/src/world.rs", "+    pub speed: f64,"),
            file("crates/horizon-mod-wasm/src/host.rs", "+fn call() {}"),
            file("crates/horizon-mod-render/src/render.rs", "+    pub size: u32,"),
            dict(file("crates/horizon-client/src/motion.rs", None, "renamed"), changes=0,
                 previous_filename="crates/horizon-mod-vocab/src/motion.rs"),
            file(surface, "+#[replaceable]\n fn light() {}"),
            file(surface, " #[mod_api::replaceable]\n-fn light() {}\n+fn light(level: u8) {}"),
            file(surface, "+#[\n+    mod_api::host_call\n+]"),
            file(surface, "+use mod_api::{other, replaceable as r};"),
            file(surface, None),
            file(surface, '+#[horizon_loop(name = "x.tick", side = "server")]'),
            file("extras/mods/map/src/lib.rs", "+#[mod_api::extension]\n+pub trait Map {}"),
            file("crates/horizon-core/src/identifier.rs", "+    pub fn from_path() {}"),
            dict(file("crates/horizon-world/src/fog.rs", "@@ -8 +8 @@\n-    d: [u8; 2],\n+    d: [u8; 3],"), sha="marked"),
            dict(file("crates/horizon-world/src/fog.rs", "@@ -8 +7,0 @@\n-    e: u8,"), sha="marked"),
            dict(file("crates/horizon-world/src/mist.rs", None, "renamed"), sha="marked", changes=0,
                 previous_filename="crates/horizon-world/src/fog.rs"),
            dict(file("crates/horizon-world/src/motion.rs", "+fn a() {}", "renamed"), sha="ordinary",
                 previous_filename="crates/horizon-mod-vocab/src/motion.rs"),
            dict(file(surface, "+fn a() {}"), sha="unreadable"),
            dict(file(surface, "+fn a() {}"), additions=900),
            dict(file(surface, "-fn a() {}"), sha="ordinary", deletions=900),
            dict(file("crates/horizon-client/src/table.inc", None), additions=30000),
        ]:
            with self.subTest(change=change):
                self.pr, self.comments = dict(PR, title="docs: typo", labels=[]), []
                self.files = [self.game, {"sha": "ordinary", **change}]
                scope = self.decide()
                self.assertEqual(scope.label, "needs-design")
                self.comments = [approve(scope)]
                self.assertEqual(self.decide().label, "design-approved")
                self.push()
                self.assertTrue(self.decide().blocked)

    def test_an_extension_point_is_not_hidden_by_one_removed_elsewhere(self):
        self.files = [file("crates/horizon-client/src/a.rs", "-#[replaceable]\n-fn a() {}"),
                      file("crates/horizon-client/src/b.rs", "+#[replaceable]\n+fn b() {}")]
        self.assertTrue(self.decide().blocked)

    def test_a_mark_covers_its_signature_or_its_whole_trait(self):
        lines = [list(r) for r in gate.marked_lines(self.MARKED)]
        self.assertEqual(lines, [[3, 4, 5, 6, 7, 8, 9]])
        trait = "#[mod_api::extension]\npub trait Map {\n    fn a() {}\n    fn b(); // }\n}\nfn c() {}"
        self.assertEqual([list(r) for r in gate.marked_lines(trait)], [[1, 2, 3, 4, 5]])
        self.assertFalse(list(gate.marked_lines('let e = path.extension(); let k = CapabilityKey::extension("a:b");')))

    def test_every_core_module_the_mod_api_names_counts_as_its_contract(self):
        named = set()
        for path in [*ROOT.glob("crates/horizon-mod-vocab/src/**/*.rs"), *ROOT.glob("crates/horizon-mod-api/src/**/*.rs")]:
            if gate.TEST_FILE.search(path.as_posix()):
                continue
            code = re.sub(r"//[^\n]*", "", path.read_text(encoding="utf-8"))
            for use in re.finditer(r"\bhorizon_core::(?:(\w+)::|\{)", code):
                if use[1]:
                    named.add(use[1])
                    continue
                group, depth = "", 1
                for c in code[use.end():]:
                    depth += (c == "{") - (c == "}")
                    if not depth:
                        break
                    group += c if depth == 1 else ""
                named.update(re.findall(r"(\w+)::", group))
        self.assertIn("identifier", named)
        self.assertLessEqual(named, gate.CORE_MODULES)

    def test_the_old_word_spec_works_like_design(self):
        for body, blocked in [("Spec: #17", False), ("design: #17\nSpec: #17", False), ("Design: #17\nSpec: #18", True)]:
            with self.subTest(body=body):
                self.pr = dict(self.pr, body=body)
                self.assertEqual(self.decide().blocked, blocked)
        self.pr, self.discussion = dict(self.pr, body="Spec: #17"), []
        self.assertIn("Resolve the design on #17", self.decide().message)
        self.assertTrue(gate.proposal({"title": "Spec: sample terrain"}))

    def test_a_hold_on_a_pr_with_only_the_old_word_can_be_lifted(self):
        refactor = dict(PR, title="refactor: split the world", labels=[], body="Spec: #17")
        for files in ([self.game], [InternalReviewTests.hook],
                      [file("crates/horizon-mod-vocab/src/world.rs", "-pub struct Motion {", "removed")]):
            with self.subTest(files=files):
                self.pr, self.files, self.comments = refactor, files, [comment("/design hold")]
                held = self.decide()
                self.assertEqual(held.label, "needs-design")
                self.comments.append(approve(held))
                self.assertEqual(self.decide().label, "design-approved")

    def test_an_old_spec_title_gets_a_hint_but_blocks_no_claim(self):
        plain = dict(ISSUE, title="Spec: split the world", body="Move the world into a crate.", labels=[])
        history = []
        self.api.comments, self.api.issue = lambda n: history, lambda n: (self.issue, history)
        with mock.patch.object(gate, "Github", return_value=self.api):
            for issue, comments, refused in [
                (plain, [], False),
                (dict(plain, title="Design: split the world"), [], True),
                (dict(ISSUE, title="Spec: sample terrain"), [], True),  # It answers the design questions.
                (plain, [comment("/design hold")], True),
            ]:
                history[:] = comments
                with self.subTest(issue=issue["title"], comments=comments):
                    self.assertEqual(bool(gate.claim_refusal("example/repo", issue, 9)), refused)
                    self.issue = issue
                    with mock.patch.object(gate.pr_labels, "Api") as labels, mock.patch.object(gate.ns, "gh") as gh:
                        labels.return_value.existing_labels.return_value = set(gate.LABELS)
                        design_note.publish(self.api, {"issue": issue}, "")
                        self.assertEqual(labels.return_value.add.called, refused)
                        note = gh.call_args.args[-1]
                        self.assertEqual("only needed for new features" in note, not refused)
                        self.assertEqual("Limitation" in note, bool(gate.missing(issue["body"])))

    def test_the_old_word_alone_does_not_ask_for_a_design(self):
        self.discussion, refactor = [], dict(PR, title="refactor: split the world", labels=[])
        self.pr = dict(refactor, body="Spec: #17")
        self.assertFalse(self.decide().label)
        self.files = [InternalReviewTests.hook]
        for body in ("Spec: #17", "Architecture: #17\nSpec: #18"):
            self.pr = dict(refactor, body=body)
            self.assertEqual(self.decide().label, "needs-architecture")
        self.pr, self.files, self.comments = dict(refactor, body="Spec: #17"), [self.game], [comment("/design hold")]
        self.assertIn("Resolve the design on #17", self.decide().message)

    def test_growth_found_by_the_sdk_comparison_needs_the_pr_approval(self):
        self.assertFalse(self.decide().blocked)
        self.assertTrue(self.decide(growth=True).blocked)

    def test_hold_and_mod_on_the_pr_or_issue_block_until_lifted(self):
        for where in (self.comments, self.discussion):
            for command, label in [("/design hold", "needs-design"), ("/design mod", "belongs-in-mod")]:
                where.append(comment(command))
                self.assertEqual(self.decide().label, label)
                self.push()
                self.assertEqual(self.decide().label, label)
                where.pop()
        self.comments = [comment("/design hold"), comment("/design approve " + "0" * 16)]
        held = self.decide()
        self.assertEqual(held.label, "needs-design")
        self.comments.append(approve(held, 9))  # The PR's author can't lift it.
        self.assertTrue(self.decide().blocked)
        self.comments.append(approve(held))
        self.assertFalse(self.decide().blocked)
        self.push("c")
        self.assertFalse(self.decide().blocked)
        self.comments = [comment("/design mod"), comment("/design approve " + "0" * 16)]
        self.assertEqual(self.decide().label, "belongs-in-mod")
        # Lifting a hold isn't the approval a contract change needs.
        self.files = [self.api_change]
        self.assertTrue(self.decide().blocked)

    def test_the_note_says_the_reviewer_checks_the_scope(self):
        self.pr = dict(self.pr, changed_files=1)
        with mock.patch.object(gate.pr_labels, "Api") as labels, mock.patch.object(gate.ns, "gh") as gh:
            labels.return_value.existing_labels.return_value = set(gate.LABELS)
            design_note.publish(self.api, {"pull_request": self.pr}, "")
            labels.return_value.add.assert_called_once_with(18, ["design-approved"])
            self.assertIn("stays within the plan", gh.call_args.args[-1])


class Decisions(unittest.TestCase):
    def setUp(self):
        self.issue = gate.issue_decision(ISSUE, [], REVIEWERS)
        self.discussion = [approve(self.issue)]
        self.scope = self.review()

    def review(self, comments=(), pr=PR, issue=ISSUE):
        return gate.pull_decision(pr, ["mod API declaration"], comments, REVIEWERS,
                                  lambda n: (issue, self.discussion))

    def test_only_independent_reviewers_can_approve_the_issue_or_head(self):
        self.assertTrue(self.scope.blocked)
        self.assertEqual(self.review([approve(self.scope)]).label, "design-approved")
        for user in (8, 9, 11):
            self.discussion = [approve(self.issue, user)]
            self.assertFalse(self.review().token)
        self.discussion = [approve(self.issue)]
        self.assertTrue(self.review([approve(self.scope, 9)]).blocked)
        self.assertTrue(self.review([approve(self.issue)]).blocked)

    def test_edited_bot_and_quoted_decisions_are_ignored(self):
        command = approve(self.scope)
        for c in [dict(command, updated_at="t1"), comment(command["body"], kind="Bot"),
                  comment("🤖 Agent: " + command["body"]), comment("> " + command["body"]),
                  comment(command["body"] + "\nextra")]:
            self.assertTrue(self.review([c]).blocked)

    def test_revision_and_revocation(self):
        approved = [approve(self.scope)]
        self.assertTrue(self.review(approved, pr=dict(PR, head={"sha": "b" * 40})).blocked)
        self.assertTrue(self.review(approved, pr=dict(PR, number=19)).blocked)
        self.assertTrue(self.review(approved, issue=dict(ISSUE, state="closed")).blocked)
        self.assertTrue(self.review(approved, issue=dict(ISSUE, pull_request={})).blocked)
        changed = dict(ISSUE, body=ISSUE["body"] + " and a solver")
        self.assertTrue(self.review(approved, issue=changed).blocked)
        self.discussion.append(approve(gate.issue_decision(changed, [], REVIEWERS)))
        self.assertTrue(self.review(approved, issue=changed).blocked)
        self.discussion.append(comment("/design mod"))
        self.assertEqual(self.review(approved).label, "belongs-in-mod")

    def test_edited_decision_never_revives_a_previous_approval(self):
        approval = approve(self.scope)
        for text in ["/design hold", "/design mod", approval["body"]]:
            history = [approval, dict(comment(text), updated_at="t1")]
            self.assertTrue(self.review(history).blocked)
            self.assertFalse(self.review(history + [approval]).blocked)
        for text in ["/design check", "Updated measurements"]:
            self.assertFalse(self.review([approval, dict(comment(text), updated_at="t1")]).blocked)

    def test_no_link_ambiguous_link_or_approval_label_cannot_authorize(self):
        for body in ["", "<!-- Design: #17 -->", "Design: #17\nDesign: #2"]:
            pr = dict(PR, body=body, labels=[{"name": "design-approved"}])
            self.assertTrue(self.review([approve(self.scope)], pr=pr).blocked)
        self.assertTrue(self.review([approve(self.scope), comment("/design hold")]).blocked)
        self.assertFalse(gate.pull_decision(dict(PR, body=""), [], [], REVIEWERS, None).blocked)
        self.assertTrue(gate.pull_decision(dict(PR, body=""), [], [comment("/design hold")], REVIEWERS, None).blocked)

    def test_a_reviewer_losing_their_grant_stops_authorizing_design(self):
        paused = mock.Mock(paused=True, members={10: "reviewer"})
        with mock.patch.object(gate.ns, "read_council", return_value=frozenset({7})), \
                mock.patch.object(gate.ns, "read_reviewers", return_value=paused):
            api = gate.Github("example/repo")
            self.assertTrue(gate.issue_decision(ISSUE, self.discussion, api.reviewers).blocked)
            self.assertFalse(gate.issue_decision(ISSUE, [approve(self.issue, 7)], api.reviewers).blocked)

    def test_stale_labels_clear_after_removing_the_feature_but_explicit_holds_still_apply(self):
        pr = dict(PR, body="", labels=[{"name": "needs-design"}, {"name": design_note.REVIEW}])
        decision = gate.pull_decision(pr, [], [], REVIEWERS, None)
        self.assertFalse(decision.blocked)
        self.assertTrue(gate.pull_decision(pr, [], [comment("/design hold")], REVIEWERS, None).blocked)
        api = mock.Mock(repo="example/repo")
        api.evaluate.return_value = (decision, pr, [], [])
        with mock.patch.object(gate.pr_labels, "Api") as labels:
            design_note.publish(api, {"pull_request": pr}, "budgeted")
            labels.return_value.remove.assert_called_once_with(18, "needs-design")
            labels.return_value.add.assert_not_called()

    def test_incomplete_files_changed_head_or_missing_usage_information(self):
        api = gate.Github("example/repo")
        api.pages = lambda path: []
        api.get = lambda path: PR
        with self.assertRaisesRegex(gate.ns.Refused, "incomplete"):
            api.check(18, PR["head"]["sha"])
        with self.assertRaisesRegex(gate.ns.Refused, "changed"):
            api.check(18, "b" * 40)
        api.get = lambda path: dict(PR, title="fix: x", body="", changed_files=0)
        with self.assertRaisesRegex(gate.ns.Refused, "new public SDK"):
            api.check(18, PR["head"]["sha"], growth=True)

    def test_unavailable_reviews_are_retryable_and_do_not_change_labels(self):
        api = gate.Github("example/repo")
        api.get = lambda path: PR
        api.pages = mock.Mock(side_effect=RuntimeError("GitHub unavailable"))
        with mock.patch.object(gate.pr_labels, "Api") as labels:
            with self.assertRaisesRegex(gate.ns.Refused, "#18 .*re-run"):
                design_note.publish(api, {"pull_request": PR}, "")
            labels.assert_not_called()
        api.get = lambda path: dict(PR, title="bug: fix clouds", body="", changed_files=0)
        api.pages = lambda path: []
        self.assertFalse(api.evaluate(18)[0].blocked)

    def test_incomplete_file_list_replaces_stale_approval_and_refuses_merge(self):
        api = gate.Github("example/repo")
        pr = dict(PR, labels=[{"name": "design-approved"}], changed_files=gate.ns.LISTING_CAP)
        api.get = lambda path: pr
        api.pages = lambda path: [{}] * gate.ns.LISTING_CAP
        api.comments = lambda n: [{"id": 7, "body": gate.MARK, "user": {"id": gate.ACTIONS_ID}}]
        with mock.patch.object(gate.pr_labels, "Api") as labels, mock.patch.object(gate.ns, "gh") as gh:
            labels.return_value.existing_labels.return_value = set(gate.LABELS)
            design_note.publish(api, {"pull_request": pr}, "budgeted")
            labels.return_value.add.assert_called_once_with(18, ["needs-design"])
            labels.return_value.remove.assert_called_once_with(18, "design-approved")
            self.assertIn("repos/example/repo/issues/comments/7", gh.call_args.args)
            self.assertIn("incomplete file list", gh.call_args.args[-1])
        with self.assertRaisesRegex(gate.ns.Refused, "incomplete file list"):
            api.check(18, pr["head"]["sha"])

    def test_greptile_scope_is_opt_in_and_does_not_repeat_on_push(self):
        ask = design_note.request_review
        wire = ["capability or wire contract"]
        self.assertFalse(ask(PR, wire, self.scope, ""))
        self.assertFalse(ask(PR, wire, gate.Decision("needs-design"), "mod-api"))
        self.assertFalse(ask(dict(PR, draft=True), wire, self.scope, "mod-api"))
        self.assertFalse(ask(PR, ["new game feature"], self.scope, "mod-api"))
        self.assertFalse(ask(PR, ["mod API declaration"], self.scope, "capabilities"))
        self.assertTrue(ask(PR, ["mod API declaration"], self.scope, "mod-api"))
        self.assertTrue(ask(PR, wire, self.scope, "capabilities"))
        self.assertTrue(ask(PR, ["new game feature"], self.scope, "budgeted"))
        self.assertFalse(ask(dict(PR, state="closed"), wire, self.scope, "budgeted"))
        self.assertFalse(ask(dict(PR, base={"ref": "release"}), wire, self.scope, "budgeted"))
        self.assertFalse(ask(PR, wire, gate.Decision("needs-design"), "budgeted"))
        self.assertFalse(ask(dict(PR, labels=[{"name": design_note.REVIEW}]), wire, self.scope, "mod-api"))

    def test_budget_across_pages_prioritizes_wire_then_sdk_then_other_features(self):
        now = datetime(2026, 12, 31, tzinfo=timezone.utc)

        def permits(signal, count, days=1):
            def page(*args):
                offset = int(args[-1].split("=")[1]) if args[-1].startswith("after=") else 0
                stamp = (now - timedelta(days=days)).isoformat()
                data = {"nodes": [{"updatedAt": stamp}] * min(100, count - offset),
                        "pageInfo": {"hasNextPage": count > offset + 100, "endCursor": str(offset + 100)}}
                return json.dumps({"data": {"repository": {"pullRequests": data}}})

            with mock.patch.object(gate.ns, "gh", side_effect=page):
                return design_note.within_budget("example/repo", [signal], now)

        self.assertTrue(permits("new game feature", 119))
        self.assertFalse(permits("new game feature", 120))
        self.assertTrue(permits("new game feature", 120, days=7))
        self.assertTrue(permits("mod API declaration", 579))
        self.assertFalse(permits("mod API declaration", 580))
        self.assertTrue(permits("capability or wire contract", 619))
        self.assertFalse(permits("capability or wire contract", 620))
        self.assertTrue(permits("capability or wire contract", 620, days=31))

    def test_queued_review_rechecks_approval_and_never_labels_when_budget_is_unavailable(self):
        api = mock.Mock(repo="example/repo")
        for decision, budget in [(gate.Decision("needs-design"), True), (self.scope, False)]:
            api.evaluate.return_value = (decision, PR, [], ["mod API declaration"])
            with mock.patch.object(design_note, "within_budget", return_value=budget), \
                    mock.patch.object(gate.pr_labels, "Api") as labels:
                design_note.review(api, {"pull_request": PR}, "budgeted")
                labels.return_value.add.assert_not_called()

    def test_note_and_labels_change_in_place_and_preserve_unrelated_labels(self):
        api = mock.Mock(repo="example/repo")
        pr = dict(PR, labels=[{"name": "needs-design"}, {"name": "feature"}])
        comments = [{"id": 7, "body": gate.MARK, "user": {"id": gate.ACTIONS_ID}}]
        api.evaluate.return_value = (self.review([approve(self.scope)]), pr, comments, [])
        with mock.patch.object(gate.pr_labels, "Api") as labels, mock.patch.object(gate.ns, "gh") as gh:
            labels.return_value.existing_labels.return_value = set(gate.LABELS)
            design_note.publish(api, {"pull_request": pr}, "")
            labels.return_value.add.assert_called_once_with(18, ["design-approved"])
            labels.return_value.remove.assert_called_once_with(18, "needs-design")
            self.assertIn("repos/example/repo/issues/comments/7", gh.call_args.args)
