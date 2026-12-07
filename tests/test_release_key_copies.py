"""The server installers trust exactly the release keys in crates/horizon-release-sign/release-keys.txt, and fetch
Horizon's releases list from the first of horizon_addresses::DIST_BASES.

PURPOSE: packaging/server/install.sh and install.ps1 carry their own copy of the release public keys, and their
signature tests swap in a throwaway key, so a key added to (or removed from) release-keys.txt and not to them
would go unnoticed until a server install refused a real release (docs/release-flow.md, "Rotating the key").
REFS: crates/horizon-release-sign/src/lib.rs (parse_keys), tests/test_install_sh_signature.py,
tests/test_install_ps1_signature.py. No network.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def listed_keys():
    text = (ROOT / "crates/horizon-release-sign/release-keys.txt").read_text(encoding="utf-8")
    return [line.strip() for line in text.splitlines() if line.strip() and not line.strip().startswith("#")]


def one_line(path, pattern):
    matches = re.findall(pattern, (ROOT / path).read_text(encoding="utf-8"), re.MULTILINE)
    if len(matches) != 1:
        raise AssertionError(f"{path}: expected one key line, found {len(matches)}")
    return matches[0]


class ReleaseKeyCopies(unittest.TestCase):
    def test_the_list_has_keys(self):
        self.assertTrue(listed_keys(), "release-keys.txt lists no key")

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
