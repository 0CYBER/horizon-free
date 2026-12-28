import contextlib
import copy
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import generate_packet_id_adapter, generate_packet_ids

INFO = {"id": "test", "protocol_version": 1, "name": "test"}
REPORT = {
    "handshake": {"serverbound": {"minecraft:intention": {"protocol_id": 0}}},
    "status": {
        "clientbound": {"minecraft:status_response": {"protocol_id": 0}},
        "serverbound": {"minecraft:status_request": {"protocol_id": 0}},
    },
    **{state: {
        "clientbound": {"minecraft:" + state: {"protocol_id": 0}},
        "serverbound": {"minecraft:" + state: {"protocol_id": 0}},
    } for state in ("login", "configuration", "play")},
}


class GeneratePacketIdsTests(unittest.TestCase):
    def test_unqualified_packet_id_names_itself(self):
        with self.assertRaisesRegex(ValueError, "unqualified packet id: unqualified_name"):
            generate_packet_ids.const_name("unqualified_name")

    def test_qualified_packet_id_becomes_a_const_name(self):
        self.assertEqual(generate_packet_ids.const_name("minecraft:clientbound/status/ping"), "CLIENTBOUND_STATUS_PING")

    def test_render_is_rustfmt_formatted(self):
        text = generate_packet_ids.render(REPORT, INFO)
        self.assertEqual(text, generate_packet_ids.rustfmt(text))
        self.assertIn("pub const INTENTION: i32 = 0;", text)

    def test_render_rejects_incomplete_or_unrecognized_flows_and_invalid_ids(self):
        for change in (
            lambda r: r.clear(),
            lambda r: r.update(transfer=r["play"]),
            lambda r: r["status"].update(sideways={}),
            lambda r: r["login"].pop("clientbound"),
            lambda r: r["play"]["serverbound"].clear(),
            lambda r: r["handshake"]["serverbound"]["minecraft:intention"].update(protocol_id=False),
            lambda r: r["handshake"]["serverbound"]["minecraft:intention"].update(protocol_id=1),
        ):
            report = copy.deepcopy(REPORT)
            change(report)
            with self.subTest(report=report), self.assertRaises(ValueError):
                generate_packet_ids.render(report, INFO)

    def test_adapter_checks_renames_in_the_same_state_and_direction(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for version, name in (("old", "old"), ("new", "new")):
                reports = root / version / "datagen/reports"
                reports.mkdir(parents=True)
                report = copy.deepcopy(REPORT)
                report["play"]["clientbound"] = {"minecraft:" + name: {"protocol_id": 0}}
                (reports / "packets.json").write_text(json.dumps(report))
            out = root / "adapter.rs"
            args = ["adapter", "--old", str(root / "old"), "--new", str(root / "new"), "--out", str(out)]
            rename = ["--rename", "minecraft:old=minecraft:new"]
            with mock.patch.object(generate_packet_id_adapter.lab, "version_info", return_value=INFO):
                with mock.patch.object(sys, "argv", args + rename):
                    generate_packet_id_adapter.main()
                self.assertIn("PLAY_CLIENTBOUND: &[Option<u8>] = &[\n    Some(0)", out.read_text())
                for invalid in (rename * 2, ["--rename", "minecraft:typo=minecraft:new"],
                                ["--rename", "minecraft:old=minecraft:login"],
                                ["--serverbound-rename", "minecraft:old=minecraft:new"]):
                    with (self.subTest(args=invalid), mock.patch.object(sys, "argv", args + invalid),
                          contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit)):
                        generate_packet_id_adapter.main()

    def test_check_flags_a_stale_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            report = Path(tmp) / "packets.json"
            report.write_text(json.dumps(REPORT), encoding="utf-8")
            out = Path(tmp) / "ids.rs"
            out.write_text(generate_packet_ids.render(REPORT, INFO), encoding="utf-8", newline="\n")
            script = str(Path(generate_packet_ids.__file__))
            argv = [script, "--report", str(report), "--out", str(out), "--check"]
            with (
                mock.patch.object(generate_packet_ids.lab, "version_info", return_value=INFO),
                mock.patch.object(sys, "argv", argv),
            ):
                self.assertEqual(generate_packet_ids.main(), 0)
                out.write_text(out.read_text(encoding="utf-8") + "// stale\n", encoding="utf-8", newline="\n")
                self.assertEqual(generate_packet_ids.main(), 1)


if __name__ == "__main__":
    unittest.main()
