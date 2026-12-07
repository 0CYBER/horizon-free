"""The server installers trust exactly the releases list's keys in packaging/server/releases-list-keys.txt, each one
of Horizon's release keys (crates/horizon-release-sign/release-keys.txt), and fetch Horizon's releases list from the
first of horizon_addresses::DIST_BASES.

PURPOSE: packaging/server/install.sh and install.ps1 carry their own copy of the keys the roles' `releases` role
names, and their signature tests swap in a throwaway key, so a key added to (or removed from) that list and not to
them would go unnoticed until a server install refused a real list (docs/release-flow.md, "Rotating the key").
release-keys.txt may list more: GitHub's key still signs releases there, but the roles don't name it.
REFS: crates/horizon-release-sign/src/lib.rs (parse_keys), tests/test_install_sh_signature.py,
tests/test_install_ps1_signature.py. No network.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def keys_in(path):
    text = (ROOT / path).read_text(encoding="utf-8")
    return [line.strip() for line in text.splitlines() if line.strip() and not line.strip().startswith("#")]


def listed_keys():
    return keys_in("packaging/server/releases-list-keys.txt")


def one_line(path, pattern):
    matches = re.findall(pattern, (ROOT / path).read_text(encoding="utf-8"), re.MULTILINE)
    if len(matches) != 1:
        raise AssertionError(f"{path}: expected one key line, found {len(matches)}")
    return matches[0]


class ReleaseKeyCopies(unittest.TestCase):
    def test_the_list_has_keys(self):
        self.assertTrue(listed_keys(), "releases-list-keys.txt lists no key")

    def test_each_list_key_is_a_release_key(self):
        release_keys = keys_in("crates/horizon-release-sign/release-keys.txt")
        self.assertEqual([key for key in listed_keys() if key not in release_keys], [])

    def test_install_sh_trusts_the_listed_keys(self):
        keys = one_line("packaging/server/install.sh", r'^RELEASE_KEYS="([^"]*)"$').split()
        self.assertEqual(keys, listed_keys())

    def test_install_ps1_trusts_the_listed_keys(self):
        keys = re.findall(r'"([^"]+)"', one_line("packaging/server/install.ps1", r"^\$ReleaseKeys = @\((.*)\)$"))
        self.assertEqual(keys, listed_keys())

    def test_both_installers_fetch_the_list_from_the_built_in_base(self):
        addresses = (ROOT / "crates/horizon-addresses/src/lib.rs").read_text(encoding="utf-8")
        first = re.search(r'pub const DIST_BASES: &\[&str\] = &\["([^"]+)"', addresses).group(1)
        self.assertEqual(one_line("packaging/server/install.sh", r'^DIST="([^"]*)"$'), first)
        self.assertEqual(one_line("packaging/server/install.ps1", r'^\$Dist = "([^"]*)"$'), first)


if __name__ == "__main__":
    unittest.main()
