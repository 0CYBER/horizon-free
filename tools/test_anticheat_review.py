"""Synthetic controls for prediction incident review."""
from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from anticheat_review import review


class ReviewTests(unittest.TestCase):
    def test_signed_excess_and_quarantine(self):
        def flag(day, second, name, off):
            return (
                f"[2026-12-{day} 00:00:{second:02d}] {name} failed prediction (VL 5.0): "
                f"moved up to 0.1 blocks off what its keys allow (1 tick; off {off} +0.000 +0.000, "
                "moved 0.200, client +0.200 +0.000 +0.000, ground, keys forward, at 0 0 0, "
                "using none), sent back\n"
            )

        lines = [flag(18, 0, f"peer{i}", "+0.000") for i in range(10)]
        for second in (0, 20, 40):
            for name, off in (("fast", "+0.100"), ("slow", "-0.100"), ("neutral", "+0.000")):
                lines.extend([flag(19, second, name, off)] * 2)
                lines.append(flag(19, second + 1, name, "-0.150"))
            lines.append(flag(19, second, "lag", "+0.100"))
            lines.append(f"[2026-12-19 00:00:{second:02d}] lag left the server's last 120 pings unanswered; log only\n")
            lines.append(flag(19, second, "fork", "+0.100").rstrip() + " brand=x version=y build=z\n")
            lines.append(flag(19, second, "peer0", "+0.100"))
            # A glide's line (only logged) is counted apart and ranks no one.
            glide = flag(19, second, "glider", "+0.100").replace("failed prediction (VL 5.0)",
                                                                  "gliding, would fail prediction")
            glide = glide.rstrip() + f"; {second % 3} more turns not logged, up to {second % 3}.500 blocks off;\n"
            # Twice, as overlapping logs hold it.
            lines += [glide, glide]
        with TemporaryDirectory() as folder:
            path = Path(folder) / "log"
            path.write_text("".join(lines))
            counts, results = review([path], datetime.min, datetime(2026, 12, 19), datetime.max)
        self.assertEqual(counts["glide lines"], 3)
        self.assertEqual(counts["glide turns not logged"], 3)
        self.assertEqual(counts["glide worst not logged (blocks)"], 2.5)
        self.assertEqual(counts["mixed with pings"], 3)
        self.assertEqual(counts["too few peers"], 6)
        self.assertEqual([(row[0], row[2], row[3]) for row in results],
                         [(100, 3, "fast"), (50, 3, "neutral"), (0, 3, "slow")])


if __name__ == "__main__":
    unittest.main()
