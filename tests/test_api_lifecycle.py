"""Public contract decisions on exported IDs, independent of SDK hashes and installed mods."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from tools.ci import api_lifecycle as policy, rust_changes, surface_report

ITEM = ("item", "type:Dial.rpm")
CALL = ("call", "Host::dial")
OLD = ("item", "type:Dial")
GROUP = dict(name="Dial", design=123, level="preview", owner="Rendering", items=[ITEM[1]], calls=[CALL[1]])


def rules(*groups):
    return policy.catalog(json.dumps(dict(schema=1, groups=list(groups))))


class LifecycleTests(unittest.TestCase):
    def test_default_preserves_legacy_ids_without_call_or_manifest_changes(self):
        keys = {OLD, CALL}
        self.assertEqual(policy.violations(keys, {}, (keys, {})), [])
        inventory = policy.inventory(keys, {}, "build")
        self.assertEqual(inventory["default"], "protected")
        self.assertEqual(inventory["items"], {"type:Dial": None})
        self.assertEqual(inventory["calls"], {"Host::dial": None})
        self.assertEqual(inventory["commit"], "build")

    def test_new_fields_and_wire_keys_both_need_preview(self):
        keys = {OLD, ITEM, CALL}
        before = ({OLD}, {})
        for excluded in ("items", "calls"):
            incomplete = rules(dict(GROUP, **{excluded: []}))
            self.assertEqual(len(policy.violations(keys, incomplete, before)), 1)
        self.assertFalse(policy.violations(keys, rules(GROUP), before))
        for level in ("protected", "stable", "experimental"):
            self.assertTrue(policy.violations(keys, rules(dict(GROUP, level=level)), before))
        for level in ("protected", "experimental"):
            self.assertTrue(policy.violations(keys, rules(dict(GROUP, level=level)), before, release=True))
        self.assertTrue(policy.violations(keys, rules(dict(GROUP, deprecated_since="2026-01-01",
                                                           replacement="external library")), before))

    def test_experiments_cannot_be_exported_on_either_boundary(self):
        reserve = rules(dict(GROUP, level="experimental"))
        self.assertFalse(policy.violations({OLD}, reserve))
        for key in (ITEM, CALL):
            self.assertTrue(policy.violations({OLD, key}, reserve))
        self.assertTrue(policy.violations({OLD}, rules(GROUP)))

    def test_no_downgrades_or_silent_loss_of_previously_recorded_approvals(self):
        keys = {ITEM, CALL}
        preview, stable = rules(GROUP), rules(dict(GROUP, level="stable"))
        self.assertFalse(policy.violations(keys, stable, (keys, preview)))
        for before, after in ((stable, preview), (stable, {}), (preview, {}), ({}, preview)):
            self.assertTrue(policy.violations(keys, after, (keys, before)))
            self.assertTrue(policy.violations(keys, after, (keys, before), release=True))

    def test_deprecation_is_not_a_removal_timer(self):
        keys = {ITEM, CALL}
        old = rules(dict(GROUP, deprecated_since="2020-01-01", replacement="Dial library"))
        self.assertFalse(policy.violations(keys, old, (keys, rules(GROUP))))
        self.assertTrue(policy.violations(keys, rules(GROUP), (keys, old)))
        self.assertTrue(policy.violations(set(), {}, (keys, old)))
        self.assertTrue(policy.violations({ITEM}, {}, (keys, {})))
        self.assertTrue(policy.violations(keys, rules(GROUP), (keys, old), release=True))
        self.assertTrue(policy.violations({ITEM}, {}, (keys, {}), release=True))

    def test_bad_catalog_cannot_claim_new_ids(self):
        for bad in (dict(GROUP, design=True), dict(GROUP, owner=" "), dict(GROUP, calls="X"),
                    dict(GROUP, unknown=True), dict(GROUP, replacement="no date"),
                    dict(GROUP, deprecated_since="bad", replacement="X"), dict(GROUP, deprecated_since="2026-01-01"),
                    dict(GROUP, items=["A", "A"]), dict(GROUP, level="test")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rules(bad)
        with self.assertRaises(ValueError):
            rules(GROUP, dict(GROUP, name="Another"))
        with self.assertRaises(ValueError):
            policy.catalog('{"schema":1,"groups":[],"groups":[]}')
        with self.assertRaisesRegex(ValueError, "registry"):
            policy.catalog(b'{"schema":1,"groups":[]}' + b' ' * (1 << 20))

    def test_the_first_rollout_has_no_catalog_on_its_base_but_future_deletion_fails(self):
        with tempfile.TemporaryDirectory() as directory:
            tree = Path(directory)
            inherited = surface_report.lifecycle(tree, {OLD}, None)
            with self.assertRaises(FileNotFoundError):
                surface_report.lifecycle(tree, {OLD}, inherited)

    def test_release_checks_previous_sdk_before_producing_a_separate_inventory(self):
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            dist = folder / "dist"
            dist.mkdir()
            (dist / "surface.json").write_text(json.dumps({"types": [{"id": OLD[1], "fields": [{"id": ITEM[1]}]}]}))
            (dist / "calls.json").write_text(json.dumps({"calls": [{"key": CALL[1]}]}))
            (folder / "previous-surface.json").write_text(json.dumps({"types": [{"id": OLD[1]}]}))
            (folder / "previous-calls.json").write_text('{"calls":[]}')
            catalog = folder / policy.CATALOG
            catalog.parent.mkdir(parents=True)
            with mock.patch.object(surface_report, "ROOT", folder), \
                    mock.patch.object(surface_report, "git", side_effect=lambda *a: policy.CATALOG
                                      if a[0] == "ls-tree" else '{"schema":1,"groups":[]}'):
                catalog.write_text('{"schema":1,"groups":[]}')
                with self.assertRaisesRegex(ValueError, "needs a preview"):
                    surface_report.release_inventory(dist, "build", "previous")
                catalog.write_text(json.dumps({"schema": 1, "groups": [GROUP]}))
                inv = surface_report.release_inventory(dist, "build", "previous")
                self.assertEqual(inv["calls"][CALL[1]], "Dial")
                self.assertEqual(inv["groups"]["Dial"]["design"], 123)
                self.assertEqual(sorted(p.name for p in dist.iterdir()), ["calls.json", "surface.json"])
                # Another squash before publication can promote or deprecate the Preview.
                for level in ("preview", "stable"):
                    later = dict(GROUP, level=level, deprecated_since="2026-12-01", replacement="Dial library")
                    catalog.write_text(json.dumps({"schema": 1, "groups": [later]}))
                    inv = surface_report.release_inventory(dist, "build", "previous")
                    self.assertEqual(inv["groups"]["Dial"]["deprecated_since"], "2026-12-01")
                    self.assertEqual(inv["groups"]["Dial"]["level"], level)

    def test_editing_only_the_catalog_selects_the_mod_api_check(self):
        self.assertTrue(rust_changes.needs_mod_api([policy.CATALOG]))
        self.assertTrue(rust_changes.needs_mod_api(["tools/ci/api_lifecycle.py"]))
