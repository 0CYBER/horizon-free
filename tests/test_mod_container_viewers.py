"""Run the real viewer counting of mod containers through a fake mod."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

from native_hook_sources import native_hook_sources

ROOT = Path(__file__).resolve().parents[1]


class ModContainerViewersTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("rustc"), "requires Rust")
    def test_opens_second_viewer_close_and_leaving_without_closing(self):
        source = native_hook_sources()
        start = source.index("const MOD_CONTAINER_RECHECK_TICKS:")
        end = source.index("\n}\n", source.index("pub(super) fn mod_container_recheck_entry(", start)) + 3
        functions = source[start:end].replace("pub(super) fn", "fn")
        fixture = r"""
use std::collections::HashMap;
FUNCTIONS
#[test]
fn heard_once_per_change_in_each_level() {
    let (a, b) = ((1, 64, 1), (2, 64, 2));
    let mut known = HashMap::new();
    let dim = "overworld";
    assert_eq!(mod_container_opener_delta(&mut known, dim, a, true, 0), Some((0, 1)));
    assert_eq!(mod_container_opener_delta(&mut known, dim, a, true, 1), Some((1, 2)));
    assert_eq!(mod_container_opener_delta(&mut known, dim, b, true, 2), Some((0, 1)));
    assert_eq!(mod_container_opener_delta(&mut known, "nether", a, true, 3), Some((0, 1)));
    assert_eq!(known[&(dim, a)], (2, 5));
    assert_eq!(mod_container_recheck_entry(&mut known, dim, a, 2, 5), None);
    assert_eq!(known[&(dim, a)], (2, 10));
    assert_eq!(mod_container_opener_delta(&mut known, dim, b, false, 6), Some((1, 0)));
    assert_eq!(mod_container_recheck_entry(&mut known, dim, a, 1, 10), Some((2, 1)));
    assert_eq!(mod_container_recheck_entry(&mut known, dim, a, 0, 15), Some((1, 0)));
    assert_eq!(known, HashMap::from([(("nether", a), (1, 8))]));
}
""".replace("FUNCTIONS", functions)
        with tempfile.TemporaryDirectory() as folder:
            src, exe = Path(folder) / "viewers.rs", Path(folder) / "viewers.exe"
            src.write_text(fixture, encoding="utf-8")
            subprocess.run(["rustc", "--edition=2024", "--test", str(src), "-o", str(exe)], check=True)
            subprocess.run([str(exe)], check=True)
