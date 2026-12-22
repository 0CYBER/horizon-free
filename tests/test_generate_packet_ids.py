import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import generate_packet_ids

INFO = {"protocol_version": 1, "name": "test"}
REPORT = {
    "handshake": {"serverbound": {"minecraft:intention": {"protocol_id": 0}}},
    "status": {
        "clientbound": {"minecraft:status_response": {"protocol_id": 0}},
        "serverbound": {"minecraft:status_request": {"protocol_id": 0}},
    },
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
