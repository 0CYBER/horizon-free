#!/usr/bin/env python3
"""Unit tests for tools/check_releases_list.py."""
from __future__ import annotations

import base64
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import check_releases_list as check


class CheckReleasesListTests(unittest.TestCase):
    def _write_mixins_tool(self, tmp: str, rev: str = "abc1234") -> Path:
        path = Path(tmp) / "mixins_tool.rs"
        path.write_text(f'pub const REV: &str = "{rev}";\n', encoding="utf-8")
        return path

    def test_reads_exact_mixins_rev_from_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            expected = "4b21053b491513f3991272cca1898e39889de06c"
            path = self._write_mixins_tool(tmp, rev=expected)
            self.assertEqual(check.read_mixins_rev(path), expected)

    @staticmethod
    def _index(tag, digest):
        return {"tag": tag, "files": [{"name": "sdk.json", "sha256": digest}]}

    def test_nightly_sources_reports_all_unpinned_builds_in_list_order(self) -> None:
        latest, older, oldest = ("a" * 40, "b" * 40, "c" * 40)
        body = {
            "objects": {"horizon-mixins@abc1234": {}, f"horizon@{latest}": {}},
            "tags": [
                self._index("nightly-2026-12-28-aaaaaaa", "1" * 64),
                self._index("nightly-2026-12-27-bbbbbbb", "2" * 64),
                self._index("nightly-2026-12-26-ccccccc", "3" * 64),
                self._index(f"sdk-{oldest}", "3" * 64),
                self._index(f"sdk-{latest}", "1" * 64),
                self._index(f"sdk-{older}", "2" * 64),
                self._index(f"sdk-{'d' * 40}", "4" * 64),
                {"tag": "nightly-2026-12-01-eeeeeee", "files": [{"name": "game.zip"}]},
            ],
        }
        envelope = {"payload": base64.b64encode(json.dumps(body).encode()).decode("ascii")}
        self.assertEqual(check.missing_pins(envelope, mixins_rev="abc1234"), [])
        self.assertEqual(
            check.missing_pins(envelope, mixins_rev="abc1234", nightly_sources=True),
            [f"horizon@{older}", f"horizon@{oldest}"],
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "releases.json"
            args = [str(path), "--mixins-tool", str(self._write_mixins_tool(tmp)), "--nightly-sources"]
            path.write_text(json.dumps(envelope), encoding="utf-8")
            self.assertEqual(check.main(args), 1)
            body["objects"].update({f"horizon@{older}": {}, f"horizon@{oldest}": {}})
            path.write_text(json.dumps(body), encoding="utf-8")
            self.assertEqual(check.main(args), 0)

    def test_bare_nightly_needs_its_own_source_pin(self) -> None:
        commit = "d" * 40
        body = {
            "objects": {"horizon-mixins@abc1234": {}},
            "tags": [self._index("nightly", "4" * 64), self._index(f"sdk-{commit}", "4" * 64)],
        }
        self.assertEqual(
            check.missing_pins(body, mixins_rev="abc1234", nightly_sources=True),
            [f"horizon@{commit}"],
        )

    def test_nightly_sources_rejects_missing_ambiguous_or_mismatched_sdk(self) -> None:
        nightly = self._index("nightly-2026-12-27-bbbbbbb", "2" * 64)
        one = self._index(f"sdk-{'b' * 40}", "2" * 64)
        another = self._index(f"sdk-{'b' * 39}0", "2" * 64)
        different = self._index(f"sdk-{'b' * 40}", "1" * 64)
        wrong_commit = self._index(f"sdk-{'a' * 40}", "2" * 64)
        for sdks in ([], [different], [one, another], [wrong_commit]):
            with self.subTest(sdks=sdks), self.assertRaisesRegex(ValueError, "nightly-2026-12-27-bbbbbbb"):
                check.missing_pins(
                    {"objects": {}, "tags": [nightly, *sdks]}, mixins_rev="abc1234", nightly_sources=True
                )

    def test_bad_index_entries_do_not_silently_exclude_a_nightly(self) -> None:
        index = {"name": "sdk.json", "sha256": "2" * 64}
        for files in (None, [{}], [{"name": "sdk.json"}], [index, index]):
            with self.subTest(files=files), self.assertRaises(ValueError):
                check.missing_pins(
                    {"objects": {}, "tags": [{"tag": "nightly-2026-12-27-bbbbbbb", "files": files}]},
                    mixins_rev="abc1234",
                    nightly_sources=True,
                )

    def test_accepts_present_mixins_and_horizon_pins(self) -> None:
        data = {
            "objects": {
                "horizon-mixins@aaaaaaa": {"sha256": "0" * 64},
                "horizon@bbbbbbb": {"sha256": "1" * 64},
            }
        }
        self.assertEqual(
            check.missing_pins(data, mixins_rev="aaaaaaa", horizon_rev="bbbbbbb"),
            [],
        )

    def test_reports_missing_mixins_and_horizon_pins(self) -> None:
        data = {"objects": {"horizon-mixins@0123456": {}}}
        self.assertEqual(
            check.missing_pins(data, mixins_rev="abcdef0", horizon_rev="1234567"),
            ["horizon-mixins@abcdef0", "horizon@1234567"],
        )

    def test_supports_wrapped_payload_and_signed_envelopes(self) -> None:
        for wrapper in ("payload", "signed"):
            data = {wrapper: {"objects": {"horizon-mixins@abc1234": {}}}}
            self.assertEqual(check.missing_pins(data, mixins_rev="abc1234"), [])

    def test_decodes_base64_string_payload_envelope(self) -> None:
        inner = json.dumps({"objects": {"horizon-mixins@abc1234": {}}}).encode("utf-8")
        data = {"payload": base64.b64encode(inner).decode("ascii")}
        self.assertEqual(check.missing_pins(data, mixins_rev="abc1234"), [])

    def test_rejects_malformed_base64_or_json_payload(self) -> None:
        bad_payloads = [
            "not-valid-base64!!!",
            base64.b64encode(b"{not json").decode("ascii"),
            base64.b64encode(b"[]").decode("ascii"),
            base64.b64encode(b'{"tags": []}').decode("ascii"),
        ]
        for payload in bad_payloads:
            with self.subTest(payload=payload):
                with self.assertRaises(ValueError):
                    check.missing_pins({"payload": payload}, mixins_rev="abc1234")

    def test_rejects_missing_objects_map(self) -> None:
        with self.assertRaises(ValueError):
            check.missing_pins({"tags": []}, mixins_rev="abc1234")

    def test_cli_exit_codes(self) -> None:
        rev = "abc1234"
        with tempfile.TemporaryDirectory() as tmp:
            tool_path = self._write_mixins_tool(tmp, rev=rev)
            ok_path = Path(tmp) / "ok.json"
            bad_path = Path(tmp) / "bad.json"
            ok_path.write_text(
                json.dumps({"objects": {f"horizon-mixins@{rev}": {}}}),
                encoding="utf-8",
            )
            bad_path.write_text(
                json.dumps({"objects": {"horizon-mixins@0000000": {}}}),
                encoding="utf-8",
            )
            self.assertEqual(check.main(["--mixins-tool", str(tool_path), str(ok_path)]), 0)
            self.assertEqual(check.main(["--mixins-tool", str(tool_path), str(bad_path)]), 1)

    def test_rejects_empty_or_invalid_horizon_rev(self) -> None:
        data = {"objects": {"horizon-mixins@abc1234": {}}}
        for bad in ("", "   ", "not-a-sha", "abc123", "ABCDEF0", "a" * 41):
            with self.subTest(horizon_rev=bad):
                with self.assertRaises(ValueError):
                    check.missing_pins(data, mixins_rev="abc1234", horizon_rev=bad)

    def test_rejects_unusable_wrapper_envelopes(self) -> None:
        for bad in (
            {"payload": 123, "objects": {"horizon-mixins@abc1234": {}}},
            {"payload": {}, "objects": {"horizon-mixins@abc1234": {}}},
            {"signed": "abc", "objects": {"horizon-mixins@abc1234": {}}},
            {"signed": {"tags": []}, "objects": {"horizon-mixins@abc1234": {}}},
        ):
            with self.subTest(data=bad):
                with self.assertRaises(ValueError):
                    check.missing_pins(bad, mixins_rev="abc1234")

    def test_reads_utf8_stdin_explicitly(self) -> None:
        rev = "abc1234"
        with tempfile.TemporaryDirectory() as tmp:
            tool_path = self._write_mixins_tool(tmp, rev=rev)
            valid_utf8 = json.dumps(
                {"note": "ā", "objects": {f"horizon-mixins@{rev}": {}}},
                ensure_ascii=False,
            ).encode("utf-8")
            # Wrap in cp1252 so a regression to sys.stdin.read() raises UnicodeDecodeError (0x81 undefined).
            with mock.patch.object(check.sys, "stdin", io.TextIOWrapper(io.BytesIO(valid_utf8), encoding="cp1252")):
                self.assertEqual(check.main(["--mixins-tool", str(tool_path), "-"]), 0)

            # Invalid UTF-8 bytes must fail rather than decode permissively (e.g. as latin-1).
            invalid_utf8 = (
                b'{"note": "\xff", "objects": {"horizon-mixins@'
                + rev.encode("ascii")
                + b'": {}}}'
            )
            with mock.patch.object(check.sys, "stdin", io.TextIOWrapper(io.BytesIO(invalid_utf8), encoding="latin-1")):
                self.assertEqual(check.main(["--mixins-tool", str(tool_path), "-"]), 1)


if __name__ == "__main__":
    unittest.main()
