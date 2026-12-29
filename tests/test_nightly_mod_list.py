import base64
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tests.environment import patched_environment
from tools.ci import nightly_mod_list as gate


NIGHTLY = "nightly-2026-12-27-050b304"
COMMIT = "050b304" + "a" * 33
SDK = f"sdk-{COMMIT}"
INDEX = b"this build's index"
DIGEST = hashlib.sha256(INDEX).hexdigest()


def release(tag, digest=DIGEST):
    return {"tag": tag, "files": [{"name": "sdk.json", "sha256": digest}]}


class SignedListTests(unittest.TestCase):
    def run_gate(self, snapshots):
        # Stand in for the network, the repository verifier and the clock.
        now = 0

        def advance(seconds):
            nonlocal now
            now += seconds

        def command(args, **kwargs):
            if args[0] == "curl":
                snapshot = next(snapshots)
                if isinstance(snapshot, Exception):
                    raise snapshot
                payload = json.dumps({"tags": snapshot}).encode()
                Path(args[-2]).write_text(json.dumps({"payload": base64.b64encode(payload).decode()}))
            elif now == 0:
                # The first response names both releases but fails signature verification.
                raise subprocess.CalledProcessError(1, args)

        with tempfile.TemporaryDirectory() as tmp:
            index, output, summary = [Path(tmp) / name for name in ("sdk.json", "output", "summary")]
            index.write_bytes(INDEX)
            with (patched_environment(GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(summary)),
                  patch.object(gate.time, "monotonic", lambda: now),
                  patch.object(gate.time, "sleep", advance),
                  patch.object(gate.subprocess, "run", command)):
                gate.main(NIGHTLY, COMMIT, index)
            return now, output.read_text(), summary.read_text() if summary.exists() else ""

    def test_only_one_verified_list_with_both_matching_pins_releases_the_worker(self):
        both = [release(NIGHTLY), release(SDK)]
        elapsed, output, summary = self.run_gate(iter([
            both, subprocess.TimeoutExpired("curl", 20),
            [release(NIGHTLY)], [release(SDK)],
            [release(NIGHTLY), release(SDK, "b" * 64)],
            [release(NIGHTLY), release(SDK[:-1] + "b")],
            [release("nightly-2026-12-26-050b304"), release(SDK)], both,
        ]))
        self.assertEqual(elapsed, 7 * 300)
        self.assertEqual(output, "ready=true\n")
        self.assertEqual(summary, "")

    def test_an_outdated_list_skips_the_worker_within_an_hour(self):
        elapsed, output, summary = self.run_gate(iter([[release(NIGHTLY)]] * 13))
        self.assertTrue(55 * 60 <= elapsed <= 60 * 60)
        self.assertEqual(output, "ready=false\n")
        self.assertIn("skipped: not in the signed list yet", summary)
