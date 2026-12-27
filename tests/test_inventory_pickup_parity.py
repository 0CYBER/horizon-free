"""The pickup oracle may omit hardware diagnostics only in its own hosted JVM."""
import os
import unittest
from unittest import mock

from tests import test_parity_runner
from tools.test_inventory_pickup_parity import oracle_environment


@unittest.skipUnless(os.name == "posix", "uses the Unix oracle shim")
class PickupEnvironmentTests(unittest.TestCase):
    def test_hosted_oracle_still_keys_the_real_path_and_input_and_propagates_errors(self):
        oracle = test_parity_runner.OracleReuseTests()
        oracle.setUp()
        self.addCleanup(oracle.tearDown)
        oracle.env.update(JAVA_HOME=str(oracle.bin.parent), GITHUB_WORKFLOW="parity-hosted",
                          PARITY_SHIM_REAL_PATH=f"{oracle.bin}:/usr/bin")
        with mock.patch.dict(os.environ, oracle.env, clear=True):
            oracle.oracle()
            env = oracle_environment()
            self.assertEqual(env["PARITY_SHIM_REAL_PATH"], str(oracle.bin))
            self.assertEqual(oracle.oracle(**env), 2)  # can't reuse the full PATH call
            self.assertEqual(oracle.oracle(**env), 2)
            oracle.input.write_text("changed")
            self.assertEqual(oracle.oracle(**env), 3)
            self.assertEqual(oracle.output.read_text(), "changed")
            oracle.input.write_text("fail")
            self.assertEqual(oracle.call(check=False, **env).returncode, 2)
            self.assertEqual(dict(os.environ), oracle.env)

    def test_fresh_call_keeps_the_selected_launcher(self):
        oracle = test_parity_runner.OracleReuseTests()
        oracle.setUp()
        self.addCleanup(oracle.tearDown)
        with mock.patch.dict(os.environ, {"GITHUB_WORKFLOW": "parity-hosted", "JAVA_HOME": str(oracle.bin.parent),
                                         "PATH": f"{oracle.bin}:/usr/bin"}, clear=True):
            self.assertEqual(oracle_environment()["PATH"], str(oracle.bin))
            os.environ["PATH"] = f"{oracle.shim}:{oracle.bin}"
            self.assertIsNone(oracle_environment())
