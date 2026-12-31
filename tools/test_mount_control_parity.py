#!/usr/bin/env python3
"""Compare pig, strider and llama client authority with vanilla controlling-passenger methods.

The ignored Rust fixture exercises actual client prediction and MoveVehicle packet
selection, plus the server's moved-by-client guard, without a window or network server.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

try:
    from . import lab
    from .integration_env import game_environment
except ImportError:
    import lab
    from integration_env import game_environment


def main():
    work = Path(tempfile.mkdtemp(prefix="mount-control-", dir=lab.LOCAL))
    env = game_environment(os.environ, work)
    env["JAVA_TOOL_OPTIONS"] = env.get("JAVA_TOOL_OPTIONS", "") + " -Dhorizon.mountControlReference=true"
    subprocess.run([sys.executable, str(lab.ROOT / "tools/test_command_exec_parity.py"),
                    "--only", "scoreboard", "--reference-only", "--work-dir", str(work)],
                   cwd=lab.ROOT, env=env, check=True)
    reference = work / "mount-control-reference.json"
    rows = json.loads(reference.read_text())
    if (len(rows) != 32 or sum(r["controlled"] for r in rows) != 4
            or sum(not r["server_simulates"] for r in rows) != 4):
        raise SystemExit("vanilla mount-control fixture did not cover 32 cases / four controllers")
    env["HORIZON_MOUNT_CONTROL_REFERENCE"] = str(reference)
    env["HORIZON_TEST_RESOURCES"] = os.environ.get("HORIZON_TEST_RESOURCES", str(lab.RESOURCES))
    subprocess.run(["cargo", "test", "-p", "horizon-client", "--lib",
                    "game::remote_vehicles::tests::steering_mount_control_matches_vanilla",
                    "--", "--exact", "--ignored"], cwd=lab.ROOT, env=env, check=True)
    env["HORIZON_LLAMA_CONTROL_REFERENCE"] = str(work / "llama-control-reference.json")
    subprocess.run(["cargo", "test", "-p", "horizon-client", "--lib",
                    "game::remote_vehicles::first_passenger_tests::a_llama_with_a_matching_saddle_sends_vehicle_moves",
                    "--", "--exact", "--ignored"], cwd=lab.ROOT, env=env, check=True)
    env["HORIZON_BODY_YAW_REFERENCE"] = str(work / "body-yaw-reference.json")
    for test in ("native_entity_moves::tests::entity_set_body_yaw_targets_living_owners_and_respects_overrides",
                 "native_client_session::tests::client_body_yaw_and_level_tick_rate_work_including_while_frozen"):
        subprocess.run(["cargo", "test", "-p", "horizon-client", "--lib", "game::" + test,
                        "--", "--exact", "--ignored"], cwd=lab.ROOT, env=env, check=True)
    print("mount control: 32 vanilla cases match; four controllers predict forward movement and send MoveVehicle")
    env["HORIZON_MOUNT_BODY_REFERENCE"] = str(work / "mount-body-reference.json")
    subprocess.run(["cargo", "test", "-p", "horizon-client", "--lib",
                    "game::mount_menu::tests::mount_body_wire_restrictions_and_removal",
                    "--", "--exact"], cwd=lab.ROOT, env=env, check=True)


if __name__ == "__main__":
    main()
